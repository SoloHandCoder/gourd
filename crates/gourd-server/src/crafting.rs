//! Recipes: crafting, cooking, stonecutting, smithing and brewing, and what the client's recipe book needs to know.
use crate::components::ItemExt;
use bytes::Bytes;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{RECIPES, component, id_of, item, item_components, name_of, tag};
use gourd_protocol::{ItemStack, Nbt, Packet, Text, compound};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Debug)]
pub struct Ingredient {
    /// Sorted item ids.
    pub items: Vec<u16>,
    tag: Option<String>,
}
impl Ingredient {
    fn parse(v: &Value) -> Self {
        let mut items = crate::components::holder_set("item", v);
        items.sort_unstable();
        Self { items, tag: v.as_str().and_then(|s| s.strip_prefix('#')).map(str::to_owned) }
    }
    pub fn test(&self, s: &ItemStack) -> bool {
        !s.is_empty() && self.items.binary_search(&s.id).is_ok()
    }
    /// As a holder set.
    fn write(&self, p: Packet) -> Packet {
        match &self.tag {
            Some(t) => p.varint(0).string(t),
            None => self.items.iter().fold(p.varint(self.items.len() as i32 + 1), |p, i| p.varint(*i as i32)),
        }
    }
    fn display(&self, p: Packet) -> Packet {
        self.write(p.varint(slot("tag")))
    }
}

pub enum Kind {
    Shaped {
        w: usize,
        cells: Vec<Option<Ingredient>>,
    },
    Shapeless(Vec<Ingredient>),
    /// Turns the input into another item, keeping its components.
    Transmute {
        input: Ingredient,
        material: Ingredient,
        min: usize,
        max: usize,
        add_count: bool,
    },
    Dye {
        target: Ingredient,
        dye: Ingredient,
    },
    Banner(Ingredient),
    Book {
        source: Ingredient,
        material: Ingredient,
    },
    Rocket {
        shell: Ingredient,
        fuel: Ingredient,
        star: Ingredient,
    },
    Star {
        shapes: Vec<(Ingredient, &'static str)>,
        trail: Ingredient,
        twinkle: Ingredient,
        fuel: Ingredient,
        dye: Ingredient,
    },
    Fade {
        target: Ingredient,
        dye: Ingredient,
    },
    Shield {
        target: Ingredient,
        banner: Ingredient,
    },
    /// Paper around a map zooms it out.
    Map {
        map: Ingredient,
        material: Ingredient,
    },
    Pot(Ingredient),
    Imbue {
        source: Ingredient,
        material: Ingredient,
    },
}

pub struct Recipe {
    pub name: &'static str,
    pub kind: Kind,
    result: ItemStack,
    category: String,
    group: String,
}
pub struct Cooking {
    pub name: &'static str,
    pub ingredient: Ingredient,
    pub result: ItemStack,
    pub time: i32,
    pub xp: f32,
    station: usize,
    category: String,
    group: String,
}
pub struct Cutting {
    pub name: &'static str,
    pub ingredient: Ingredient,
    pub result: ItemStack,
}
pub struct Smithing {
    pub name: &'static str,
    pub template: Ingredient,
    pub base: Ingredient,
    pub addition: Ingredient,
    result: Upgrade,
}
enum Upgrade {
    Item(ItemStack),
    Trim(String),
}

/// Recipe types cooked by furnaces, in the order of `Cooking::station`.
const COOKING: [&str; 4] = ["smelting", "blasting", "smoking", "campfire_cooking"];

pub struct Recipes {
    pub crafting: Vec<Recipe>,
    /// Crafting recipes an item takes part in.
    by_item: HashMap<u16, Vec<usize>>,
    pub cooking: Vec<Cooking>,
    cooking_by_item: HashMap<(usize, u16), usize>,
    pub stonecutting: Vec<Cutting>,
    pub smithing: Vec<Smithing>,
    /// (bottle, potion, reagent) -> (bottle, potion)
    brewing: HashMap<(u16, u16, u16), (u16, u16)>,
}

pub static ALL: LazyLock<Recipes> = LazyLock::new(load);

fn result(v: &Value) -> ItemStack {
    let mut s = ItemStack::new(v["id"].as_str().and_then(|i| id_of("item", i)).unwrap_or(0), v["count"].as_i64().unwrap_or(1) as i32);
    for (k, c) in v["components"].as_object().into_iter().flatten() {
        if let Some(id) = id_of("data_component_type", k) {
            s.set_data(id, Nbt::from_json(c));
        }
    }
    s
}

fn load() -> Recipes {
    let mut r = Recipes {
        crafting: vec![],
        by_item: HashMap::new(),
        cooking: vec![],
        cooking_by_item: HashMap::new(),
        stonecutting: vec![],
        smithing: vec![],
        brewing: HashMap::new(),
    };
    for (name, v) in RECIPES.as_object().into_iter().flatten() {
        let ing = |k: &str| Ingredient::parse(&v[k]);
        let text = |k: &str| v[k].as_str().unwrap_or("").to_owned();
        let kind = match gourd_data::strip_ns(v["type"].as_str().unwrap_or("")) {
            "crafting_shaped" => shaped(v),
            "crafting_shapeless" => Kind::Shapeless(v["ingredients"].as_array().into_iter().flatten().map(Ingredient::parse).collect()),
            "crafting_transmute" => {
                let n = |k: &str| v["material_count"][k].as_u64().unwrap_or(1) as usize;
                let add_count = v["add_material_count_to_result"] == true;
                Kind::Transmute { input: ing("input"), material: ing("material"), min: n("min"), max: n("max"), add_count }
            }
            "crafting_dye" => Kind::Dye { target: ing("target"), dye: ing("dye") },
            "crafting_special_bannerduplicate" => Kind::Banner(ing("banner")),
            "crafting_special_bookcloning" => Kind::Book { source: ing("source"), material: ing("material") },
            "crafting_special_firework_rocket" => Kind::Rocket { shell: ing("shell"), fuel: ing("fuel"), star: ing("star") },
            "crafting_special_firework_star" => {
                let shapes = v["shapes"].as_object().into_iter().flatten().map(|(k, v)| (Ingredient::parse(v), k.as_str())).collect();
                Kind::Star { shapes, trail: ing("trail"), twinkle: ing("twinkle"), fuel: ing("fuel"), dye: ing("dye") }
            }
            "crafting_special_firework_star_fade" => Kind::Fade { target: ing("target"), dye: ing("dye") },
            "crafting_special_shielddecoration" => Kind::Shield { target: ing("target"), banner: ing("banner") },
            "crafting_special_mapextending" => Kind::Map { map: ing("map"), material: ing("material") },
            "crafting_decorated_pot" => Kind::Pot(ing("back")),
            "crafting_imbue" => Kind::Imbue { source: ing("source"), material: ing("material") },
            "stonecutting" => {
                r.stonecutting.push(Cutting { name, ingredient: ing("ingredient"), result: result(&v["result"]) });
                continue;
            }
            t @ ("smithing_transform" | "smithing_trim") => {
                let result = if t == "smithing_trim" { Upgrade::Trim(text("pattern")) } else { Upgrade::Item(result(&v["result"])) };
                r.smithing.push(Smithing { name, template: ing("template"), base: ing("base"), addition: ing("addition"), result });
                continue;
            }
            "brewing" => {
                let id = |v: &Value| v.as_str().and_then(|i| id_of("item", i)).unwrap_or(0);
                let potion = |v: &Value| v.as_str().and_then(|i| id_of("potion", i)).unwrap_or(0);
                let (i, o) = (&v["input"], &v["output"]);
                let from = (id(&i["item"]), potion(&i["potion_contents"]["potions"]), id(&v["reagent"]["item"]));
                r.brewing.insert(from, (id(&o["id"]), potion(&o["components"]["minecraft:potion_contents"]["potion"])));
                continue;
            }
            t => {
                // repairing is built in
                if let Some(station) = COOKING.iter().position(|c| *c == t) {
                    let c = Cooking {
                        name,
                        ingredient: ing("ingredient"),
                        result: result(&v["result"]),
                        time: v["cookingtime"].as_i64().unwrap_or(200) as i32,
                        xp: v["experience"].as_f64().unwrap_or(0.0) as f32,
                        station,
                        category: text("category"),
                        group: text("group"),
                    };
                    for i in &c.ingredient.items {
                        r.cooking_by_item.entry((station, *i)).or_insert(r.cooking.len());
                    }
                    r.cooking.push(c);
                }
                continue;
            }
        };
        let recipe = Recipe { name, kind, result: result(&v["result"]), category: text("category"), group: text("group") };
        let mut items: Vec<u16> = recipe.kind.ingredients().iter().flat_map(|i| i.items.iter().copied()).collect();
        items.sort_unstable();
        items.dedup();
        for i in items {
            r.by_item.entry(i).or_default().push(r.crafting.len());
        }
        r.crafting.push(recipe);
    }
    r
}

fn shaped(v: &Value) -> Kind {
    let rows: Vec<&str> = v["pattern"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let key = |c: char| v["key"].get(c.to_string()).map(Ingredient::parse);
    // some patterns are padded with blank columns
    let used = |r: &&str| r.find(|c| c != ' ').zip(r.rfind(|c| c != ' '));
    let left = rows.iter().filter_map(used).map(|u| u.0).min().unwrap_or(0);
    let right = rows.iter().filter_map(used).map(|u| u.1 + 1).max().unwrap_or(0);
    Kind::Shaped { w: right - left, cells: rows.iter().flat_map(|r| r[left..right].chars()).map(key).collect() }
}

impl Kind {
    fn ingredients(&self) -> Vec<&Ingredient> {
        match self {
            Kind::Shaped { cells, .. } => cells.iter().flatten().collect(),
            Kind::Shapeless(l) => l.iter().collect(),
            Kind::Transmute { input: a, material: b, .. }
            | Kind::Dye { target: a, dye: b }
            | Kind::Book { source: a, material: b }
            | Kind::Fade { target: a, dye: b }
            | Kind::Shield { target: a, banner: b }
            | Kind::Map { map: a, material: b }
            | Kind::Imbue { source: a, material: b } => vec![a, b],
            Kind::Banner(a) | Kind::Pot(a) => vec![a],
            Kind::Rocket { shell, fuel, star } => vec![shell, fuel, star],
            Kind::Star { shapes, trail, twinkle, fuel, dye } => shapes.iter().map(|s| &s.0).chain([trail, twinkle, fuel, dye]).collect(),
        }
    }
}

/// The used part of a crafting grid.
struct Grid<'a> {
    w: usize,
    cells: Vec<&'a ItemStack>,
}
impl<'a> Grid<'a> {
    fn new(items: &'a [ItemStack], width: usize) -> Option<Self> {
        let used = || items.iter().enumerate().filter(|(_, i)| !i.is_empty()).map(|(n, _)| (n % width, n / width));
        let (x0, x1) = (used().map(|c| c.0).min()?, used().map(|c| c.0).max()?);
        let (y0, y1) = (used().map(|c| c.1).min()?, used().map(|c| c.1).max()?);
        let cells = (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| &items[y * width + x])).collect();
        Some(Self { w: x1 - x0 + 1, cells })
    }
    fn used(&self) -> impl Iterator<Item = &'a ItemStack> {
        self.cells.iter().copied().filter(|i| !i.is_empty())
    }
    /// Splits the items into the single one matching `one` and the others, which must all match `rest`.
    fn one_and(&self, one: &Ingredient, rest: &Ingredient) -> Option<(&'a ItemStack, Vec<&'a ItemStack>)> {
        let (a, b): (Vec<_>, Vec<_>) = self.used().partition(|i| one.test(i));
        (a.len() == 1 && !b.is_empty() && b.iter().all(|i| rest.test(i))).then(|| (a[0], b))
    }
}

/// Moves the components of `from` onto a recipe result.
fn keep_components(result: &ItemStack, from: &ItemStack) -> ItemStack {
    let mut out = ItemStack { components: from.components.clone(), ..result.clone() };
    if out.id == 0 {
        out.id = from.id;
    }
    for (id, v) in &result.components.added {
        out.set_component(*id, Packet::raw().bytes(v));
    }
    out
}

/// Sixteen dye names in id order.
pub fn dye_id(s: &ItemStack) -> Option<usize> {
    const NAMES: [&str; 16] = [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ];
    let name = s.text(component::DYE)?;
    NAMES.iter().position(|n| *n == name)
}
fn dye_name(id: usize) -> &'static str {
    // the white..black banners come in dye order
    name_of("item", item::WHITE_BANNER + id as u16).strip_suffix("_banner").unwrap_or("white")
}
/// Dye colour of a banner item.
pub fn banner_color(s: &ItemStack) -> Option<&'static str> {
    let i = s.id.checked_sub(item::WHITE_BANNER)?;
    (i < 16).then(|| dye_name(i as usize))
}

const LEATHER_TINTS: [i32; 16] = [
    0xF9FFFE, 0xF9801D, 0xC74EBD, 0x3AB3DA, 0xFED83D, 0x80C71F, 0xF38BAA, 0x474F52, 0x9D9D97, 0x169C9C, 0x8932B8, 0x3C44AA, 0x835432, 0x5E7C16,
    0xB02E26, 0x1D1D21,
];
const FIREWORK_TINTS: [i32; 16] = [
    0xF0F0F0, 0xEB8844, 0xC354CD, 0x6689D3, 0xDECF2A, 0x41CD34, 0xD88198, 0x434343, 0xABABAB, 0x287697, 0x7B2FBE, 0x253192, 0x51301A, 0x3B511A,
    0xB3312C, 0x1E1B1B,
];
fn firework_colors<'a>(dyes: impl IntoIterator<Item = &'a ItemStack>) -> Nbt {
    dyes.into_iter().filter_map(dye_id).map(|d| Nbt::Int(FIREWORK_TINTS[d])).collect::<Vec<_>>().into()
}

/// Average of the colours, as bright as the inputs were on average.
fn mix(colors: &[i32]) -> i32 {
    let ch = |c: i32, i: usize| c >> (16 - 8 * i) & 255;
    let n = colors.len() as i32;
    let sum: [i32; 3] = std::array::from_fn(|i| colors.iter().map(|c| ch(*c, i)).sum::<i32>() / n);
    let bright = colors.iter().map(|c| (0..3).map(|i| ch(*c, i)).max().unwrap_or(0)).sum::<i32>() as f32 / n as f32;
    let max = (*sum.iter().max().unwrap_or(&0)).max(1) as f32;
    sum.iter().fold(0, |c, v| c << 8 | (*v as f32 * bright / max) as i32)
}

fn pattern_count(s: &ItemStack) -> usize {
    s.data(component::BANNER_PATTERNS).map_or(0, |n| n.as_list().len())
}

impl Recipe {
    fn craft(&self, g: &Grid) -> Option<ItemStack> {
        let count = g.used().count();
        let mut out = self.result.clone();
        match &self.kind {
            Kind::Shaped { w, cells } => {
                let fits = |mirror: bool| {
                    cells.iter().enumerate().all(|(i, c)| {
                        let at = if mirror { i - i % w + (w - 1 - i % w) } else { i };
                        c.as_ref().map_or(g.cells[at].is_empty(), |c| c.test(g.cells[at]))
                    })
                };
                (*w == g.w && cells.len() == g.cells.len() && (fits(false) || fits(true))).then_some(out)
            }
            Kind::Shapeless(list) => {
                let items: Vec<_> = g.used().collect();
                (items.len() == list.len() && assign(list, &items, 0)).then_some(out)
            }
            Kind::Transmute { input, material, min, max, add_count } => {
                let (from, rest) = g.one_and(input, material)?;
                if !(*min..=*max).contains(&rest.len()) {
                    return None;
                }
                out = keep_components(&out, from);
                if *add_count {
                    out.count += rest.len() as i32;
                }
                (out.count != 1 || !out.stacks_with(from)).then_some(out)
            }
            Kind::Dye { target, dye } => {
                let (from, dyes) = g.one_and(target, dye)?;
                let mut colors: Vec<i32> = from.data(component::DYED_COLOR).and_then(|c| c.as_i64()).map(|c| c as i32).into_iter().collect();
                colors.extend(dyes.iter().filter_map(|d| dye_id(d)).map(|d| LEATHER_TINTS[d]));
                out = keep_components(&out, from);
                out.set_data(component::DYED_COLOR, Nbt::Int(mix(&colors)));
                Some(out)
            }
            Kind::Banner(banner) => {
                let (with, blank): (Vec<_>, Vec<_>) = g.used().partition(|b| pattern_count(b) > 0);
                let ok = with.len() == 1 && blank.len() == 1 && pattern_count(with[0]) <= 6 && g.used().all(|b| banner.test(b));
                ok.then(|| keep_components(&out, with[0]))
            }
            Kind::Book { source, material } => {
                let (from, copies) = g.one_and(source, material)?;
                let mut book = from.data(component::WRITTEN_BOOK_CONTENT)?;
                let generation = book.i64("generation").unwrap_or(0);
                if generation > 1 {
                    return None;
                }
                book.set("generation", generation as i32 + 1);
                out = keep_components(&out, from);
                out.count = copies.len() as i32;
                out.set_data(component::WRITTEN_BOOK_CONTENT, book);
                Some(out)
            }
            Kind::Rocket { shell, fuel, star } => {
                let n = |i: &Ingredient| g.used().filter(|s| i.test(s)).count();
                let (f, s) = (n(fuel), n(star));
                if n(shell) != 1 || !(1..=3).contains(&f) || 1 + f + s != count {
                    return None;
                }
                let explosions: Vec<Nbt> = g.used().filter(|s| star.test(s)).filter_map(|s| s.data(component::FIREWORK_EXPLOSION)).collect();
                out.set_data(component::FIREWORKS, compound! { "flight_duration" => f as i32, "explosions" => explosions });
                Some(out)
            }
            Kind::Star { shapes, trail, twinkle, fuel, dye } => {
                let n = |i: &Ingredient| g.used().filter(|s| i.test(s)).count();
                let shape: Vec<&str> = g.used().filter_map(|s| shapes.iter().find(|(i, _)| i.test(s)).map(|s| s.1)).collect();
                let (tr, tw, d) = (n(trail), n(twinkle), n(dye));
                if n(fuel) != 1 || d == 0 || tr > 1 || tw > 1 || shape.len() > 1 || 1 + tr + tw + d + shape.len() != count {
                    return None;
                }
                let e = compound! {
                    "shape" => shape.first().copied().unwrap_or("small_ball"),
                    "colors" => firework_colors(g.used()),
                    "has_trail" => tr > 0,
                    "has_twinkle" => tw > 0,
                };
                out.set_data(component::FIREWORK_EXPLOSION, e);
                Some(out)
            }
            Kind::Fade { target, dye } => {
                let (from, dyes) = g.one_and(target, dye)?;
                let mut e = from.data(component::FIREWORK_EXPLOSION).unwrap_or(compound! { "shape" => "small_ball" });
                e.set("fade_colors", firework_colors(dyes));
                out = keep_components(&out, from);
                out.set_data(component::FIREWORK_EXPLOSION, e);
                Some(out)
            }
            Kind::Shield { target, banner } => {
                let (shield, banners) = g.one_and(target, banner)?;
                if banners.len() != 1 || pattern_count(shield) > 0 {
                    return None;
                }
                out = keep_components(&out, shield);
                out.set_data(component::BANNER_PATTERNS, banners[0].data(component::BANNER_PATTERNS).unwrap_or(Nbt::List(vec![])));
                out.set_data(component::BASE_COLOR, banner_color(banners[0])?.into());
                Some(out)
            }
            Kind::Map { map, material } => {
                let around = g.w == 3 && count == 9 && g.cells.iter().enumerate().all(|(i, c)| i == 4 || material.test(c));
                (around && map.test(g.cells[4])).then(|| crate::maps::zoomed_out(g.cells[4]))?
            }
            Kind::Pot(part) => {
                let sides = [1, 3, 5, 7];
                if g.w != 3 || g.cells.len() != 9 || count != 4 || !sides.iter().all(|i| part.test(g.cells[*i])) {
                    return None;
                }
                let side = |i: usize| ItemStack { count: 1, ..g.cells[i].clone() }.to_nbt();
                out.set_data(component::POT_DECORATIONS, compound! { "back" => side(1), "left" => side(3), "right" => side(5), "front" => side(7) });
                Some(out)
            }
            Kind::Imbue { source, material } => {
                let ok = g.w == 3 && count == 9 && g.cells.iter().enumerate().all(|(i, c)| if i == 4 { source.test(c) } else { material.test(c) });
                out.set_data(component::POTION_CONTENTS, ok.then(|| g.cells[4].data(component::POTION_CONTENTS))??);
                Some(out)
            }
        }
    }
}

/// Can every ingredient from `i` on get its own item?
fn assign(list: &[Ingredient], items: &[&ItemStack], used: u32) -> bool {
    let Some((first, rest)) = list.split_first() else { return true };
    (0..items.len()).any(|n| used >> n & 1 == 0 && first.test(items[n]) && assign(rest, items, used | 1 << n))
}

/// Two damaged items of a kind become one, without enchantments other than curses.
fn repair(g: &Grid) -> Option<ItemStack> {
    let items: Vec<_> = g.used().collect();
    let [a, b] = items[..] else { return None };
    if a.id != b.id || a.count != 1 || b.count != 1 || a.max_damage() == 0 || b.max_damage() == 0 {
        return None;
    }
    let max = a.max_damage().max(b.max_damage());
    let left = a.max_damage() - a.damage() + b.max_damage() - b.damage() + max * 5 / 100;
    let mut out = ItemStack::new(a.id, 1);
    out.set_data(component::MAX_DAMAGE, Nbt::Int(max));
    out.set_damage((max - left).max(0));
    let mut curses = a.enchants();
    merge_enchants(&mut curses, &b.enchants());
    curses.retain(|e| is_curse(e.0));
    out.set_enchants(&curses);
    Some(out)
}
pub fn is_curse(enchantment: u16) -> bool {
    gourd_data::in_tag("enchantment", "curse", enchantment)
}
/// Adds what is missing and keeps the higher level of the rest.
pub fn merge_enchants(into: &mut Vec<(u16, i32)>, from: &[(u16, i32)]) {
    for (id, l) in from {
        match into.iter_mut().find(|e| e.0 == *id) {
            Some(e) => e.1 = e.1.max(*l),
            None => into.push((*id, *l)),
        }
    }
}

fn find(g: &Grid) -> Option<(&'static Recipe, ItemStack)> {
    // only recipes that know the rarest of the items can match
    let candidates = g.used().map(|i| ALL.by_item.get(&i.id).map_or(&[][..], |v| v)).min_by_key(|v| v.len()).unwrap_or(&[]);
    candidates.iter().map(|r| &ALL.crafting[*r]).find_map(|r| Some((r, r.craft(g)?)))
}
/// The result of a crafting grid that is `width` slots wide, empty if nothing matches.
pub fn craft(items: &[ItemStack], width: usize) -> ItemStack {
    let Some(g) = Grid::new(items, width) else { return ItemStack::EMPTY };
    find(&g).map(|f| f.1).or_else(|| repair(&g)).unwrap_or(ItemStack::EMPTY)
}
/// Name of the recipe that a crafting grid makes.
pub fn recipe_for(items: &[ItemStack], width: usize) -> Option<&'static str> {
    Some(find(&Grid::new(items, width)?)?.0.name)
}

/// What stays in the grid when one of these is used up.
pub fn remainder(s: &ItemStack) -> ItemStack {
    let id = match s.id {
        item::WATER_BUCKET | item::LAVA_BUCKET | item::MILK_BUCKET => item::BUCKET,
        item::DRAGON_BREATH | item::HONEY_BOTTLE => item::GLASS_BOTTLE,
        _ => return ItemStack::EMPTY,
    };
    ItemStack::new(id, 1)
}
/// Uses one item of every slot and returns what doesn't fit back into the grid.
pub fn consume(items: &mut [ItemStack], result: &ItemStack) -> Vec<ItemStack> {
    let mut left = vec![];
    // copying banners and books gives the original back
    let copied = match result.id {
        item::WRITTEN_BOOK => |s: &ItemStack| s.id == item::WRITTEN_BOOK,
        _ if banner_color(result).is_some() => |s: &ItemStack| banner_color(s).is_some() && pattern_count(s) > 0,
        _ => |_: &ItemStack| false,
    };
    for i in items.iter_mut().filter(|i| !i.is_empty()) {
        let one = i.take(1);
        let rest = if copied(&one) { one } else { remainder(&one) };
        if i.is_empty() {
            *i = rest;
        } else if i.stacks_with(&rest) && i.count < i.max_stack() {
            i.count += 1;
        } else if !rest.is_empty() {
            left.push(rest);
        }
    }
    left
}

/// Cooking recipe for an item. `kind` is `smelting`, `blasting`, `smoking` or `campfire_cooking`.
pub fn cooking(kind: &str, s: &ItemStack) -> Option<&'static Cooking> {
    let station = COOKING.iter().position(|c| *c == kind)?;
    ALL.cooking_by_item.get(&(station, s.id)).filter(|_| !s.is_empty()).map(|i| &ALL.cooking[*i])
}

/// Ticks a furnace burns with this item, 0 if it is no fuel.
pub fn burn_time(s: &ItemStack) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let Some(kind) = item_components(s.id)["cooking_fuel"]["burn_time"].as_str() else { return 0 };
    match kind.trim_start_matches("minecraft:cooking/time_") {
        "bamboo" | "wool_slabs" => 50,
        "wool_carpets" => 67,
        "dry_plants" | "wood_items_extra_small" | "wool" => 100,
        "wood_slabs" => 150,
        "wood_items_large" => 200,
        "wood_items_small" | "roots" | "wood_blocks" => 300,
        "hanging_signs" => 800,
        "boats" => 1200,
        "coal" => 1600,
        "blaze_rod" => 2400,
        "dried_kelp_block" => 4001,
        "coal_block" => 16000,
        "lava_bucket" => 20000,
        _ => 0,
    }
}

/// Results a stonecutter offers, in the order the client shows them.
pub fn stonecutting(s: &ItemStack) -> Vec<&'static Cutting> {
    ALL.stonecutting.iter().filter(|r| r.ingredient.test(s)).collect()
}

/// The recipe a smithing table would use.
pub fn smithing(template: &ItemStack, base: &ItemStack, addition: &ItemStack) -> Option<&'static Smithing> {
    ALL.smithing.iter().find(|r| r.template.test(template) && r.base.test(base) && r.addition.test(addition))
}
/// Result of a smithing table.
pub fn smith(template: &ItemStack, base: &ItemStack, addition: &ItemStack) -> ItemStack {
    let Some(r) = smithing(template, base, addition) else { return ItemStack::EMPTY };
    match &r.result {
        Upgrade::Item(i) => keep_components(i, base),
        Upgrade::Trim(pattern) => {
            let Some(material) = addition.text(component::PROVIDES_TRIM_MATERIAL) else { return ItemStack::EMPTY };
            let mut out = ItemStack { count: 1, ..base.clone() };
            out.set_data(component::TRIM, compound! { "material" => material, "pattern" => pattern.clone() });
            if out.components == base.components { ItemStack::EMPTY } else { out }
        }
    }
}

fn potion_of(s: &ItemStack) -> Option<u16> {
    id_of("potion", s.data(component::POTION_CONTENTS)?.str("potion")?)
}
/// What a bottle turns into with a reagent.
pub fn brew(bottle: &ItemStack, reagent: &ItemStack) -> Option<ItemStack> {
    if bottle.is_empty() || reagent.is_empty() {
        return None;
    }
    let (id, potion) = *ALL.brewing.get(&(bottle.id, potion_of(bottle)?, reagent.id))?;
    let mut out = ItemStack { id, count: 1, ..bottle.clone() };
    out.set_data(component::POTION_CONTENTS, compound! { "potion" => format!("minecraft:{}", name_of("potion", potion)) });
    Some(out)
}
pub fn is_reagent(s: &ItemStack) -> bool {
    !s.is_empty() && ALL.brewing.keys().any(|k| k.2 == s.id)
}
pub fn is_brewing_input(s: &ItemStack) -> bool {
    !s.is_empty() && (ALL.brewing.keys().any(|k| k.0 == s.id) || gourd_data::in_tag("item", "brewing_potion_inputs", s.id))
}

// What the client is told.

fn slot(name: &str) -> i32 {
    id_of("slot_display", name).unwrap_or(0) as i32
}
fn station(p: Packet, item: u16) -> Packet {
    p.varint(slot("item")).varint(item as i32)
}
fn result_display(p: Packet, s: &ItemStack) -> Packet {
    let c = &s.components;
    let p = p.varint(slot("item_stack")).varint(s.id as i32).varint(s.count).varint(c.added.len() as i32).varint(0);
    c.added.iter().fold(p, |p, (id, v)| p.varint(*id as i32).bytes(v))
}
fn display_kind(p: Packet, name: &str) -> Packet {
    p.varint(id_of("recipe_display", name).unwrap_or(0) as i32)
}

/// Something the recipe book can show, by display id.
#[derive(Clone, Copy)]
pub enum Shown {
    Crafting(&'static Recipe),
    Cooking(&'static Cooking),
    Cutting(&'static Cutting),
    Smithing(&'static Smithing),
}
impl Shown {
    pub fn name(self) -> &'static str {
        match self {
            Shown::Crafting(r) => r.name,
            Shown::Cooking(c) => c.name,
            Shown::Cutting(c) => c.name,
            Shown::Smithing(r) => r.name,
        }
    }
    /// Ingredients to lay out: one entry per grid cell for shaped recipes.
    pub fn layout(self) -> (Option<usize>, Vec<Option<&'static Ingredient>>) {
        match self {
            Shown::Cooking(c) => (None, vec![Some(&c.ingredient)]),
            Shown::Cutting(c) => (None, vec![Some(&c.ingredient)]),
            Shown::Smithing(r) => (None, vec![Some(&r.template), Some(&r.base), Some(&r.addition)]),
            Shown::Crafting(r) => match &r.kind {
                Kind::Shaped { w, cells } => (Some(*w), cells.iter().map(Option::as_ref).collect()),
                Kind::Transmute { input, material, min, .. } => {
                    (None, std::iter::once(input).chain(std::iter::repeat_n(material, *min)).map(Some).collect())
                }
                k => (None, k.ingredients().into_iter().map(Some).collect()),
            },
        }
    }
    fn write(self, p: Packet) -> Packet {
        match self {
            Shown::Cooking(c) => {
                let p = c.ingredient.display(display_kind(p, "furnace")).varint(slot("any_fuel"));
                let block = [item::FURNACE, item::BLAST_FURNACE, item::SMOKER, item::CAMPFIRE][c.station];
                station(result_display(p, &c.result), block).varint(c.time).f32(c.xp)
            }
            Shown::Cutting(c) => station(result_display(c.ingredient.display(display_kind(p, "stonecutter")), &c.result), item::STONECUTTER),
            Shown::Smithing(r) => {
                let p = [&r.template, &r.base, &r.addition].iter().fold(display_kind(p, "smithing"), |p, i| i.display(p));
                let p = match &r.result {
                    Upgrade::Item(i) => result_display(p, i),
                    Upgrade::Trim(pattern) => {
                        let p = r.addition.display(r.base.display(p.varint(slot("smithing_trim"))));
                        p.varint(id_of("trim_pattern", pattern).unwrap_or(0) as i32 + 1)
                    }
                };
                station(p, item::SMITHING_TABLE)
            }
            Shown::Crafting(r) => {
                let (w, cells) = self.layout();
                let p = match w {
                    Some(w) => display_kind(p, "crafting_shaped").varint(w as i32).varint((cells.len() / w) as i32),
                    None => display_kind(p, "crafting_shapeless"),
                };
                let p = p.list(cells.iter(), |p, c| match c {
                    Some(i) => i.display(p),
                    None => p.varint(slot("empty")),
                });
                station(result_display(p, &r.result), item::CRAFTING_TABLE)
            }
        }
    }
    fn group(self) -> &'static str {
        match self {
            Shown::Cooking(c) => &c.group,
            Shown::Crafting(r) => &r.group,
            _ => "",
        }
    }
    fn category(self) -> String {
        match self {
            Shown::Cooking(c) => {
                let kind = match c.category.as_str() {
                    k @ ("food" | "blocks") => k,
                    _ => "misc",
                };
                match (c.station, kind) {
                    (0, k) => format!("furnace_{k}"),
                    (1, "blocks") => "blast_furnace_blocks".into(),
                    (1, _) => "blast_furnace_misc".into(),
                    (3, _) => "campfire".into(),
                    _ => "smoker_food".into(),
                }
            }
            Shown::Crafting(r) => match r.category.as_str() {
                "building" => "crafting_building_blocks".into(),
                k @ ("redstone" | "equipment") => format!("crafting_{k}"),
                _ => "crafting_misc".into(),
            },
            Shown::Cutting(_) => "stonecutter".into(),
            Shown::Smithing(_) => "smithing".into(),
        }
    }
}

/// Recipes with a display; the index is the display id.
pub static SHOWN: LazyLock<Vec<Shown>> = LazyLock::new(|| {
    let shown = |r: &&Recipe| matches!(r.kind, Kind::Shaped { .. } | Kind::Shapeless(_) | Kind::Transmute { .. }) && r.result.id != 0;
    let crafting = ALL.crafting.iter().filter(shown).map(Shown::Crafting);
    let cooking = ALL.cooking.iter().map(Shown::Cooking);
    crafting.chain(cooking).chain(ALL.stonecutting.iter().map(Shown::Cutting)).chain(ALL.smithing.iter().map(Shown::Smithing)).collect()
});
/// Display id by recipe name.
pub static SHOWN_AS: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| SHOWN.iter().enumerate().map(|(i, r)| (r.name(), i)).collect());

/// Recipes of a kind that the recipe book ignores, because their ingredients vary.
pub fn is_special(name: &str) -> bool {
    let kind = gourd_data::strip_ns(RECIPES[name]["type"].as_str().unwrap_or("brewing"));
    kind.starts_with("crafting_special") || kind == "crafting_decorated_pot" || kind == "brewing"
}
/// `recipe_book_add` for recipes given by display id and whether to highlight them. `news` shows toasts,
/// `all` replaces the whole book.
pub fn book_packet(list: &[(usize, bool)], news: bool, all: bool) -> Packet {
    static GROUPS: LazyLock<HashMap<&str, i32>> = LazyLock::new(|| {
        let mut groups = HashMap::new();
        for r in SHOWN.iter().filter(|r| !r.group().is_empty()) {
            let next = groups.len() as i32 + 1;
            groups.entry(r.group()).or_insert(next);
        }
        groups
    });
    let entry = |p: Packet, (id, new): &(usize, bool)| {
        let r = SHOWN[*id];
        let category = id_of("recipe_book_category", &r.category()).unwrap_or(0);
        let needs: Vec<_> = r.layout().1.into_iter().flatten().collect();
        let toast = news && RECIPES[r.name()]["show_notification"] != false;
        let p = r.write(p.varint(*id as i32)).varint(GROUPS.get(r.group()).copied().unwrap_or(0)).varint(category as i32);
        p.bool(true).list(needs.iter(), |p, i| i.write(p)).u8(toast as u8 | (*new as u8) << 1)
    };
    Packet::new(s2c::RECIPE_BOOK_ADD).list(list.iter(), entry).bool(all)
}

/// `place_ghost_recipe` for a display.
pub fn ghost_packet(container: i32, shown: Shown) -> Packet {
    shown.write(Packet::new(s2c::PLACE_GHOST_RECIPE).varint(container))
}

/// What a joining client needs: which items fit where, and stonecutter recipes.
pub static JOIN_PACKET: LazyLock<Bytes> = LazyLock::new(|| {
    let cooking = |s: usize| ALL.cooking.iter().filter(move |c| c.station == s).flat_map(|c| c.ingredient.items.clone()).collect::<Vec<_>>();
    let smithing = |f: fn(&Smithing) -> &Ingredient| ALL.smithing.iter().flat_map(|r| f(r).items.clone()).collect::<Vec<_>>();
    let brewing = |f: fn(&(u16, u16, u16)) -> u16| ALL.brewing.keys().map(f).collect::<Vec<_>>();
    let sets = [
        ("smithing_base", smithing(|r| &r.base)),
        ("smithing_template", smithing(|r| &r.template)),
        ("smithing_addition", smithing(|r| &r.addition)),
        ("furnace_input", cooking(0)),
        ("blast_furnace_input", cooking(1)),
        ("smoker_input", cooking(2)),
        ("campfire_input", cooking(3)),
        ("brewing_input", brewing(|k| k.0).into_iter().chain(tag("item", "brewing_potion_inputs").iter().copied()).collect()),
        ("brewing_reagent", brewing(|k| k.2)),
    ];
    let update = Packet::new(s2c::UPDATE_RECIPES)
        .list(sets.into_iter(), |p, (name, mut items)| {
            items.sort_unstable();
            items.dedup();
            p.string(&format!("minecraft:{name}")).list(items.iter(), |p, i| p.varint(*i as i32))
        })
        .list(ALL.stonecutting.iter(), |p, c| result_display(c.ingredient.write(p), &c.result));
    update.build()
});

/// Name of an item as plain text component, for messages.
pub fn item_name(s: &ItemStack) -> Text {
    Text(item_components(s.id)["item_name"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::item::*;

    fn grid(w: usize, items: &[u16]) -> Vec<ItemStack> {
        let mut g: Vec<_> = items.iter().map(|i| ItemStack::new(*i, (*i != 0) as i32)).collect();
        g.resize(w * w, ItemStack::EMPTY);
        g
    }
    fn made(w: usize, items: &[u16]) -> (u16, i32) {
        let r = craft(&grid(w, items), w);
        (r.id, r.count)
    }

    #[test]
    fn ordinary_recipes() {
        assert_eq!(made(2, &[OAK_LOG]), (OAK_PLANKS, 4));
        assert_eq!(made(2, &[0, 0, 0, OAK_LOG]), (OAK_PLANKS, 4));
        assert_eq!(made(2, &[OAK_PLANKS, 0, BIRCH_PLANKS]), (STICK, 4));
        let (p, s) = (OAK_PLANKS, STICK);
        assert_eq!(made(3, &[p, p, 0, p, s, 0, 0, s]).0, WOODEN_AXE);
        assert_eq!(made(3, &[p, p, 0, s, p, 0, s, 0]).0, WOODEN_AXE, "mirrored");
        assert_eq!(made(3, &[p, p, p, p, 0, p, p, p, p]), (CHEST, 1));
        assert_eq!(made(3, &[p, p, p, p, s, p, p, p, p]), (0, 0));
        assert_eq!(made(3, &[RED_MUSHROOM, 0, 0, BOWL, 0, 0, BROWN_MUSHROOM]).0, MUSHROOM_STEW);
        assert_eq!(made(2, &[]), (0, 0));
    }

    #[test]
    fn every_displayed_recipe_makes_its_result() {
        for r in ALL.crafting.iter().filter(|r| matches!(r.kind, Kind::Shaped { .. } | Kind::Shapeless(_))) {
            let (w, cells) = Shown::Crafting(r).layout();
            let mut g = vec![ItemStack::EMPTY; 9];
            for (i, c) in cells.iter().enumerate() {
                let at = w.map_or(i, |w| i / w * 3 + i % w);
                g[at] = ItemStack::new(c.map_or(0, |c| c.items[0]), c.is_some() as i32);
            }
            assert_eq!(craft(&g, 3).id, r.result.id, "{}", r.name);
        }
    }

    #[test]
    fn special_recipes() {
        let mut sword = ItemStack::new(IRON_SWORD, 1);
        sword.set_damage(200);
        let r = craft(&[sword.clone(), sword.clone(), ItemStack::EMPTY, ItemStack::EMPTY], 2);
        assert_eq!((r.id, r.damage()), (IRON_SWORD, 250 - 50 - 50 - 12));

        let r = craft(&grid(2, &[LEATHER_HELMET, RED_DYE]), 2);
        assert_eq!(r.int(component::DYED_COLOR), 0xB02E26);

        let mut banner = ItemStack::new(RED_BANNER, 1);
        let layer = compound! { "pattern" => "minecraft:creeper", "color" => "black" };
        banner.set_data(component::BANNER_PATTERNS, vec![layer].into());
        let mut g = vec![banner.clone(), ItemStack::new(RED_BANNER, 1), ItemStack::EMPTY, ItemStack::EMPTY];
        assert_eq!(craft(&g, 2), banner);
        assert!(consume(&mut g, &banner).is_empty());
        assert_eq!(g[0], banner);
        assert!(g[1].is_empty());

        let shield = craft(&[ItemStack::new(SHIELD, 1), banner, ItemStack::EMPTY, ItemStack::EMPTY], 2);
        assert_eq!((shield.text(component::BASE_COLOR).as_deref(), pattern_count(&shield)), (Some("red"), 1));

        let star = craft(&grid(2, &[GUNPOWDER, BLUE_DYE, DIAMOND]), 2);
        assert_eq!(star.data(component::FIREWORK_EXPLOSION).unwrap().get("colors").unwrap().as_list(), [Nbt::Int(FIREWORK_TINTS[11])]);
        let rocket = craft(&[star, ItemStack::new(PAPER, 1), ItemStack::new(GUNPOWDER, 1), ItemStack::new(GUNPOWDER, 1)], 2);
        assert_eq!((rocket.id, rocket.count), (FIREWORK_ROCKET, 3));
        assert_eq!(rocket.data(component::FIREWORKS).unwrap().i64("flight_duration"), Some(2));

        let pot = craft(&grid(3, &[0, BRICK, 0, BRICK, 0, BRICK, 0, BRICK]), 3);
        assert_eq!(pot.id, DECORATED_POT);
    }

    #[test]
    fn buckets_come_back() {
        let mut g = grid(3, &[MILK_BUCKET, MILK_BUCKET, MILK_BUCKET, SUGAR, EGG, SUGAR, WHEAT, WHEAT, WHEAT]);
        let cake = craft(&g, 3);
        assert_eq!(cake.id, CAKE);
        assert!(consume(&mut g, &cake).is_empty());
        assert_eq!(g.iter().map(|i| i.id).collect::<Vec<_>>(), [BUCKET, BUCKET, BUCKET, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn stations() {
        let one = |i| ItemStack::new(i, 1);
        assert_eq!(cooking("smelting", &one(RAW_IRON)).unwrap().result.id, IRON_INGOT);
        assert!(cooking("smoking", &one(RAW_IRON)).is_none());
        assert_eq!((burn_time(&one(COAL)), burn_time(&one(OAK_PLANKS)), burn_time(&one(STONE))), (1600, 300, 0));
        for (name, v) in gourd_data::ITEM_COMPONENTS.as_object().unwrap() {
            if v.get("cooking_fuel").is_some() {
                assert!(burn_time(&one(id_of("item", name).unwrap())) > 0, "{name}");
            }
        }
        assert!(stonecutting(&one(STONE)).iter().any(|r| r.result.id == STONE_STAIRS));
        let mut axe = one(DIAMOND_AXE);
        axe.set_damage(3);
        let r = smith(&one(NETHERITE_UPGRADE_SMITHING_TEMPLATE), &axe, &one(NETHERITE_INGOT));
        assert_eq!((r.id, r.damage()), (NETHERITE_AXE, 3));
        let r = smith(&one(DUNE_ARMOR_TRIM_SMITHING_TEMPLATE), &one(IRON_HELMET), &one(QUARTZ));
        assert_eq!(r.data(component::TRIM).unwrap().str("pattern"), Some("minecraft:dune"));
        let mut water = one(POTION);
        water.set_data(component::POTION_CONTENTS, compound! { "potion" => "minecraft:water" });
        let awkward = brew(&water, &one(NETHER_WART)).unwrap();
        assert_eq!(potion_of(&awkward), id_of("potion", "awkward"));
        assert!(brew(&awkward, &one(DIRT)).is_none());
    }

    #[test]
    fn join_packet_builds() {
        assert!(JOIN_PACKET.len() > 1000);
    }
}
