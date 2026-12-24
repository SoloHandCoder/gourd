//! Makes the server's data out of the official server jar: recipes, loot tables, tags, texts, worlds, buildings...
//!
//! What only the running official server knows (block states, hardness, item components...) is in `tables/` instead, see
//! `tools/extract`. Any change to this file makes every server prepare its data again.
use crate::{download::Parts, unzip};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Registries that clients want to be told about, all of them made of files in the jar.
const SYNCED: &str = "worldgen/biome chat_type trim_pattern trim_material wolf_variant wolf_sound_variant pig_variant pig_sound_variant
frog_variant cat_variant cat_sound_variant cow_variant cow_sound_variant chicken_variant chicken_sound_variant zombie_nautilus_variant
painting_variant sulfur_cube_archetype dimension_type damage_type banner_pattern enchantment jukebox_song instrument test_environment
test_instance dialog world_clock timeline decorated_pot_pattern block_transformer worldgen/block_state_provider block_sound_set dispense_behavior";

/// Texts the server prints itself: console, log, remote console.
const TEXTS: &str = "advancements. argument. arguments. attribute.name. block.minecraft. advMode. chat.coordinates chat.square_brackets
chat.type. clear. command commands. death. disconnect. effect.minecraft. enchantment.level. enchantment.minecraft. entity.minecraft.
entity.not_summonable gameMode. item.minecraft. multiplayer. options.difficulty. parsing. permissions. sleep. slot. snbt. team.";

/// Folders with the buildings that the world generator uses.
const BUILDINGS: &str = "ancient_city abandoned_camp bastion desert_well fossil end_city igloo nether_fossils pillager_outpost ruined_portal
shipwreck spring trail_ruins trial_chambers underwater_ruin village woodland_mansion";

/// Left in buildings from old versions, or the same as when missing.
const USELESS: &str = "UUID Dimension HandItems ArmorItems HurtByTimestamp HurtTime DeathTime FallFlying PortalCooldown Leashed OwnerUUID
TimeInOverworld AbsorptionAmount Air Fire OnGround Invulnerable fall_distance attributes Motion RecipesUsed lit_total_time
cooking_time_spent cooking_total_time lit_time_remaining CookingTimes CookingTotalTimes";

fn listed(list: &str, name: &str) -> bool {
    list.split_whitespace().any(|n| n == name)
}
fn strip(name: &str) -> &str {
    crate::strip_ns(name)
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], |a| a)
}

/// The official files by path, below `data/minecraft/` and `assets/minecraft/`.
struct Files(BTreeMap<String, Vec<u8>>);

impl Files {
    fn read(jar: &[u8]) -> Result<Self> {
        // the jar that is downloaded holds the real one, next to its libraries
        let inner = unzip(jar, |n| n.starts_with("META-INF/versions/") && n.ends_with(".jar"))?;
        let [(_, inner)] = &inner[..] else { bail!("there is no server in it") };
        let wanted = |n: &str| match n.strip_prefix("data/minecraft/") {
            Some(n) => n.ends_with(".json") || building(n).is_some(),
            None => n.starts_with("assets/minecraft/lang/"),
        };
        let files = unzip(inner, wanted)?.into_iter();
        Ok(Self(files.map(|(n, b)| (n.trim_start_matches("data/minecraft/").trim_start_matches("assets/minecraft/").to_owned(), b)).collect()))
    }
    fn json(&self, path: &str) -> Result<Value> {
        let file = self.0.get(path).with_context(|| format!("{path} is missing"))?;
        serde_json::from_slice(file).with_context(|| path.to_owned())
    }
    /// Everything in a folder, by path without extension. This order makes the ids.
    fn tree(&self, folder: &str) -> Result<Vec<(String, Value)>> {
        let folder = format!("{folder}/");
        let inside = self.0.range(folder.clone()..).take_while(|(n, _)| n.starts_with(&folder));
        inside
            .filter_map(|(n, _)| Some((n, n[folder.len()..].strip_suffix(".json")?)))
            .map(|(path, name)| Ok((name.to_owned(), self.json(path)?)))
            .collect()
    }
    fn names(&self, folder: &str) -> Result<Vec<String>> {
        Ok(self.tree(folder)?.into_iter().map(|e| e.0).collect())
    }
    fn object(&self, folder: &str) -> Result<Value> {
        Ok(Value::Object(self.tree(folder)?.into_iter().collect()))
    }
}

/// The name of a building that is used, from its path.
fn building(path: &str) -> Option<&str> {
    let name = path.strip_prefix("structure/")?.strip_suffix(".nbt")?;
    listed(BUILDINGS, name.split('/').next()?).then_some(name)
}

/// All data by name, as JSON apart from `structures`.
pub fn prepare(jar: &[u8]) -> Result<Parts> {
    let f = Files::read(jar)?;
    let registries = SYNCED.split_whitespace().map(|r| Ok((r.to_owned(), json!(f.names(r)?)))).collect::<Result<Map<_, _>>>()?;
    let mut structures = f.names("worldgen/structure")?;
    structures.extend(f.names("tags/worldgen/structure")?.iter().map(|t| format!("#{t}")));
    let names = json!({ "structure": structures, "template_pool": f.names("worldgen/template_pool")?, "feature": f.names("worldgen/feature")? });
    // what jukeboxes, goat horns, paintings and trial spawners know about their registry entries
    let devices = ["jukebox_song", "instrument", "painting_variant", "trial_spawner"];
    let devices = devices.into_iter().map(|r| Ok((r.to_owned(), f.object(r)?))).collect::<Result<Map<_, _>>>()?;
    let made = [
        ("tags", tags(&f, &registries)?),
        ("registries", registries.into()),
        ("names", names),
        ("devices", devices.into()),
        ("variants", variants(&f)?),
        ("trades", trades(&f)?),
        ("transforms", transforms(&f)?),
        ("sound_sets", sound_sets(&f)?),
        ("lang", texts(&f)?),
        ("worldgen", worldgen(&f)?),
        ("recipes", f.object("recipe")?),
        ("advancements", f.object("advancement")?),
        ("loot_tables", f.object("loot_table")?),
        ("dispense_behaviors", f.object("dispense_behavior")?),
        ("damage_types", f.object("damage_type")?),
        ("enchantments", f.object("enchantment")?),
        ("biomes", f.object("worldgen/biome")?),
        ("dimension_types", f.object("dimension_type")?),
    ];
    let mut all: Vec<_> = made.into_iter().map(|(n, v)| (n, v.to_string().into_bytes())).collect();
    all.push(("structures", buildings(&f)?));
    Ok(all)
}

/// registry -> tag -> ids
fn tags(f: &Files, synced: &Map<String, Value>) -> Result<Value> {
    /// The ids of a tag and of the tags in it, in order and each once.
    fn resolve(all: &BTreeMap<String, Value>, ids: &BTreeMap<&str, usize>, name: &str, out: &mut Vec<usize>, depth: u32) -> Result<()> {
        let tag = all.get(name).with_context(|| format!("there is no tag {name}"))?;
        if depth > 50 {
            bail!("the tag {name} contains itself");
        }
        for v in list(&tag["values"]) {
            let (entry, required) = if v.is_object() { (text(&v["id"]), v["required"] != false) } else { (text(v), true) };
            if let Some(t) = entry.strip_prefix('#') {
                resolve(all, ids, strip(t), out, depth + 1)?;
            } else if let Some(&id) = ids.get(strip(entry)) {
                if !out.contains(&id) {
                    out.push(id);
                }
            } else if required {
                bail!("the tag {name} has the unknown entry {entry}");
            }
        }
        Ok(())
    }
    let fixed: Map<String, Value> = serde_json::from_str(crate::STATIC_REGISTRIES)?;
    let mut out = Map::new();
    for (registry, names) in fixed.iter().chain(synced) {
        let all: BTreeMap<String, Value> = f.tree(&format!("tags/{registry}"))?.into_iter().collect();
        let ids = list(names).iter().enumerate().map(|(i, n)| (text(n), i)).collect();
        let mut tags = Map::new();
        for name in all.keys() {
            let mut members = vec![];
            resolve(&all, &ids, name, &mut members, 0).with_context(|| registry.clone())?;
            tags.insert(name.clone(), json!(members));
        }
        if !tags.is_empty() {
            out.insert(registry.clone(), tags.into());
        }
    }
    Ok(out.into())
}

/// Animal variants: registry -> variant -> biome, `#biome tag` or null for no condition
fn variants(f: &Files) -> Result<Value> {
    let mut out = Map::new();
    for registry in SYNCED.split_whitespace().filter(|r| r.ends_with("_variant")) {
        let all = f.tree(registry)?;
        if all.iter().any(|(_, v)| v.get("spawn_conditions").is_some()) {
            let biome = |v: &Value| list(&v["spawn_conditions"]).iter().find_map(|c| c.get("condition")).map_or(Value::Null, |c| c["biomes"].clone());
            out.insert(registry.into(), all.iter().map(|(n, v)| (n.clone(), biome(v))).collect());
        }
    }
    Ok(out.into())
}

/// Villager trades: profession or wandering_trader -> per level or set [how many offers, [trades]]
fn trades(f: &Files) -> Result<Value> {
    let (trades, tags) = (f.object("villager_trade")?, f.object("tags/villager_trade")?);
    fn find(trades: &Value, tags: &Value, name: &str) -> Vec<Value> {
        match name.strip_prefix('#') {
            None => vec![trades[strip(name)].clone()],
            Some(t) => list(&tags[strip(t)]["values"]).iter().flat_map(|v| find(trades, tags, text(v))).collect(),
        }
    }
    let mut out = Map::new();
    for (path, set) in f.tree("trade_set")? {
        let who = path.split('/').next().unwrap_or_default();
        let set = json!([set["amount"], find(&trades, &tags, text(&set["trades"]))]);
        out.entry(who).or_insert_with(|| json!([])).as_array_mut().context("trades")?.push(set);
    }
    Ok(out.into())
}

/// Blocks that a tool or honeycomb turns into others: item -> [{ blocks: { from: to }, ... }]
fn transforms(f: &Files) -> Result<Value> {
    let one = |e: &Value| {
        let (mut blocks, mut need_air) = (Map::new(), false);
        for r in list(&e["block_state_provider"]["rules"]) {
            let alone = std::slice::from_ref(&r["if_true"]);
            let conditions = Some(list(&r["if_true"]["predicates"])).filter(|c| !c.is_empty()).unwrap_or(alone);
            need_air |= conditions.len() > 1;
            let to = r["then"].get("source").unwrap_or(&r["then"]);
            let from = match &conditions[0]["blocks"] {
                Value::Array(a) => a.iter().map(|b| text(b).to_owned()).collect(),
                Value::String(s) => vec![s.clone()],
                _ => vec![format!("#{}", text(&conditions[0]["tag"]))],
            };
            blocks.extend(from.iter().map(|k| (k.replace("minecraft:", ""), strip(text(&to["id"])).into())));
        }
        let not_below = match &e["disallowed_faces"] {
            Value::String(s) => s == "down",
            v => list(v).iter().any(|f| f == "down"),
        };
        json!({ "blocks": blocks, "need_air": need_air, "sound": strip(text(&e["sound"])), "particle": text(&e["particle"]),
            "not_below": not_below, "loot": strip(text(&e["loot"])) })
    };
    Ok(f.tree("block_transformer")?.into_iter().map(|(tool, v)| (tool, list(&v).iter().map(one).collect::<Value>())).collect())
}

fn sound_sets(f: &Files) -> Result<Value> {
    let plain = |v: &Value| v.as_str().map_or(v.clone(), |s| strip(s).into());
    let set = |v: Value| v.as_object().into_iter().flatten().map(|(k, v)| (strip(k).to_owned(), plain(v))).collect::<Value>();
    Ok(f.tree("block_sound_set")?.into_iter().map(|(n, s)| (n, set(s))).collect())
}

/// English for what the server prints itself.
fn texts(f: &Files) -> Result<Value> {
    let (all, old) = (f.json("lang/en_us.json")?, f.json("lang/deprecated.json")?);
    let mut all = all.as_object().context("lang")?.clone();
    for k in list(&old["removed"]) {
        all.remove(text(k));
    }
    let renamed = old["renamed"].as_object().into_iter().flatten();
    let renamed: Vec<_> = renamed.filter_map(|(old, new)| Some((text(new).to_owned(), all.remove(old)?))).collect();
    all.extend(renamed);
    let used = |k: &str| TEXTS.split_whitespace().any(|p| k.starts_with(p));
    // patterns of banners and the like
    let detail = |k: &str| (k.starts_with("block.") || k.starts_with("item.")) && k.matches('.').count() > 2;
    Ok(all.into_iter().filter(|(k, _)| used(k) && !detail(k)).collect())
}

/// Everything the world generator interprets, without namespaces.
fn worldgen(f: &Files) -> Result<Value> {
    let mut out = Map::new();
    let folders = ["noise", "material_rule", "material_condition", "carver", "feature", "placed_feature", "block_state_provider", "processor_list"];
    for k in folders.into_iter().chain(["density_function", "noise_settings", "structure", "structure_set"]) {
        out.insert(k.into(), f.object(&format!("worldgen/{k}"))?);
    }
    let of = |v: &mut Map<String, Value>, k: &str, keep: &dyn Fn(&str) -> bool| {
        v[k].as_object_mut().into_iter().for_each(|m| m.retain(|n, _| keep(n)));
    };
    of(&mut out, "density_function", &|n| !n.starts_with("overworld_amplified") && !n.starts_with("overworld_large"));
    of(&mut out, "noise_settings", &|n| ["overworld", "nether", "end"].contains(&n));
    for (_, s) in out["noise_settings"].as_object_mut().into_iter().flatten() {
        s.as_object_mut().and_then(|s| s.remove("debug_functions"));
    }

    fn members(tags: &Value, tag: &str, out: &mut Vec<String>) {
        for v in list(&tags[tag]["values"]).iter().map(text) {
            match v.strip_prefix('#') {
                Some(t) => members(tags, strip(t), out),
                None if out.iter().any(|o| o == v) => {}
                None => out.push(v.into()),
            }
        }
    }
    let tags = f.object("tags/worldgen/structure")?;
    let resolved = tags.as_object().into_iter().flatten().map(|(t, _)| {
        let mut all = vec![];
        members(&tags, t, &mut all);
        (t.clone(), json!(all))
    });
    out.insert("structure_tag".into(), resolved.collect());

    /// [kind, template, processors, projection], or a list of those
    fn element(e: &Value) -> Vec<Value> {
        let kind = strip(text(&e["element_type"]));
        let kind = kind.strip_suffix("_pool_element").unwrap_or(kind);
        if kind == "list" {
            let inside: Vec<_> = list(&e["elements"]).iter().map(element).collect();
            return vec![kind.into(), json!(inside), Value::Null, e["projection"].clone()];
        }
        let what = e.get("location").unwrap_or(&e["feature"]).clone();
        let processors = Some(&e["processors"]).filter(|p| !p.is_object() || !list(&p["processors"]).is_empty());
        vec![kind.into(), what, processors.cloned().unwrap_or_default(), e["projection"].clone()]
    }
    let pools = f.tree("worldgen/template_pool")?.into_iter().map(|(k, p)| {
        let weighted = list(&p["elements"]).iter().map(|e| [vec![e["weight"].clone()], element(&e["element"])].concat());
        (k, json!([p["fallback"], weighted.collect::<Vec<_>>()]))
    });
    out.insert("template_pool".into(), pools.collect());
    Ok(serde_json::from_str(&Value::Object(out).to_string().replace("minecraft:", ""))?)
}

/// NBT as far as it has to be understood here: everything but lists and compounds stays bytes.
#[derive(Clone)]
enum Tag {
    Plain(u8, Vec<u8>),
    List(Vec<Tag>),
    Compound(Vec<(String, Tag)>),
}

impl Tag {
    fn read(kind: u8, b: &mut &[u8]) -> Result<Tag> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
            b.split_off(..n).context("cut off")
        }
        fn number(b: &[u8]) -> usize {
            b.iter().fold(0, |n, b| n << 8 | *b as usize)
        }
        let long = |b: &[u8]| b.get(..4).map(number).context("cut off");
        let size = match kind {
            1 => 1,
            2 => 2,
            3 | 5 => 4,
            4 | 6 => 8,
            7 => 4 + long(b)?,
            8 => 2 + b.get(..2).map(number).context("cut off")?,
            11 => 4 + 4 * long(b)?,
            12 => 4 + 8 * long(b)?,
            9 => {
                let kind = take(b, 1)?[0];
                let n = number(take(b, 4)?);
                return Ok(Tag::List((0..n).map(|_| Tag::read(kind, b)).collect::<Result<_>>()?));
            }
            10 => {
                let mut all = vec![];
                loop {
                    let kind = take(b, 1)?[0];
                    if kind == 0 {
                        return Ok(Tag::Compound(all));
                    }
                    let n = number(take(b, 2)?);
                    let name = String::from_utf8(take(b, n)?.to_vec())?;
                    all.push((name, Tag::read(kind, b)?));
                }
            }
            _ => bail!("unknown kind {kind}"),
        };
        Ok(Tag::Plain(kind, take(b, size)?.to_vec()))
    }
    fn kind(&self) -> u8 {
        match self {
            Tag::Plain(kind, _) => *kind,
            Tag::List(_) => 9,
            Tag::Compound(_) => 10,
        }
    }
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Tag::Plain(_, b) => out.extend(b),
            Tag::List(l) => {
                out.push(l.first().map_or(0, Tag::kind));
                out.extend((l.len() as u32).to_be_bytes());
                l.iter().for_each(|t| t.write(out));
            }
            Tag::Compound(c) => {
                for (name, t) in c {
                    out.push(t.kind());
                    out.extend(Tag::string(name).1);
                    t.write(out);
                }
                out.push(0);
            }
        }
    }
    fn string(s: &str) -> (u8, Vec<u8>) {
        (8, [&(s.len() as u16).to_be_bytes(), s.as_bytes()].concat())
    }
    fn text(s: &str) -> Tag {
        let (kind, bytes) = Self::string(s);
        Tag::Plain(kind, bytes)
    }
    fn ints(all: &[i32]) -> Tag {
        let bytes = std::iter::once(all.len() as i32).chain(all.iter().copied()).flat_map(i32::to_be_bytes);
        Tag::Plain(11, bytes.collect())
    }

    fn get(&self, name: &str) -> Option<&Tag> {
        self.entries().iter().find(|e| e.0 == name).map(|e| &e.1)
    }
    fn entries(&self) -> &[(String, Tag)] {
        if let Tag::Compound(c) = self { c } else { &[] }
    }
    fn list(&self, name: &str) -> &[Tag] {
        if let Some(Tag::List(l)) = self.get(name) { l } else { &[] }
    }
    fn str(&self) -> &str {
        if let Tag::Plain(8, b) = self { std::str::from_utf8(&b[2..]).unwrap_or_default() } else { "" }
    }
    fn int(&self) -> i32 {
        if let Tag::Plain(3, b) = self { b[..].try_into().map_or(0, i32::from_be_bytes) } else { 0 }
    }
    /// The data of a block or mob without what doesn't matter.
    fn slim(&self) -> Tag {
        let empty = |t: &Tag| matches!(t, Tag::List(l) if l.is_empty()) || matches!(t, Tag::Compound(c) if c.is_empty());
        let vain = |k: &str| ["Items", "components", "patterns", "Brain", "Gossips", "Inventory"].contains(&k);
        Tag::Compound(self.entries().iter().filter(|(k, v)| !listed(USELESS, k) && !(vain(k) && empty(v))).cloned().collect())
    }
}

/// Every distinct block state once, and the buildings with their blocks run-length encoded in the order y, x, z.
fn buildings(f: &Files) -> Result<Vec<u8>> {
    let (mut states, mut all) = (States::default(), vec![]);
    for (path, file) in &f.0 {
        if let Some(name) = building(path) {
            let made = states.building(file).with_context(|| path.clone())?;
            all.push((name.to_owned(), made));
        }
    }
    if all.is_empty() {
        bail!("there are no buildings in it");
    }
    let root = Tag::Compound(vec![
        ("states".into(), Tag::List(states.names.iter().map(|s| Tag::text(s)).collect())),
        ("templates".into(), Tag::Compound(all)),
    ]);
    let mut out = vec![10, 0, 0];
    root.write(&mut out);
    Ok(out)
}

#[derive(Default)]
struct States {
    names: Vec<String>,
    ids: BTreeMap<String, i32>,
}

impl States {
    fn id(&mut self, state: &Tag) -> i32 {
        let either = |a: &str, b: &str| state.get(a).or_else(|| state.get(b));
        let props = either("Properties", "properties").map_or(&[][..], Tag::entries);
        let props: Vec<_> = props.iter().map(|(k, v)| format!("{k}={}", v.str())).collect();
        let mut name = strip(either("Name", "id").map_or("", Tag::str)).to_owned();
        if !props.is_empty() {
            name += &format!("[{}]", props.join(","));
        }
        *self.ids.entry(name).or_insert_with_key(|name| {
            self.names.push(name.clone());
            self.names.len() as i32 - 1
        })
    }

    fn building(&mut self, file: &[u8]) -> Result<Tag> {
        fn varint(mut n: usize, out: &mut Vec<u8>) {
            while n > 127 {
                out.push(n as u8 & 127 | 128);
                n >>= 7;
            }
            out.push(n as u8);
        }
        let mut plain = vec![];
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(file), &mut plain)?;
        // the root is a compound with an empty name
        let t = Tag::read(10, &mut plain.get(3..).context("cut off")?)?;
        let place = |t: &Tag, k: &str| -> Vec<i32> { t.list(k).iter().map(Tag::int).collect() };
        let size = place(&t, "size");
        let [width, height, depth] = size[..] else { bail!("it has no size") };
        let palettes = match t.get("palettes") {
            Some(Tag::List(all)) => all.iter().map(|p| if let Tag::List(p) = p { &p[..] } else { &[] }).collect(),
            _ => vec![t.list("palette")],
        };
        let (mut cells, mut extra) = (vec![0; (width * height * depth) as usize], vec![]);
        for b in t.list("blocks") {
            let [x, y, z] = place(b, "pos")[..] else { bail!("a block without a place") };
            let at = (y * width + x) * depth + z;
            *cells.get_mut(at as usize).context("a block outside")? = b.get("state").map_or(0, Tag::int) as usize + 1;
            if let Some(nbt) = b.get("nbt") {
                extra.push((at, nbt.slim()));
            }
        }
        extra.sort_by_key(|e| e.0);
        let mut runs = vec![];
        for run in cells.chunk_by(|a, b| a == b) {
            varint(run[0], &mut runs);
            varint(run.len(), &mut runs);
        }
        let palettes = palettes.into_iter().map(|p| Tag::ints(&p.iter().map(|s| self.id(s)).collect::<Vec<_>>()));
        let mut out = vec![
            ("size".into(), Tag::ints(&size)),
            ("palettes".into(), Tag::List(palettes.collect())),
            ("blocks".into(), Tag::Plain(7, [&(runs.len() as u32).to_be_bytes()[..], &runs].concat())),
        ];
        if !extra.is_empty() {
            let int = |i: i32| Tag::Plain(3, i.to_be_bytes().into());
            let extra = extra.into_iter().map(|(at, nbt)| Tag::Compound(vec![("at".into(), int(at)), ("nbt".into(), nbt)]));
            out.push(("extra".into(), Tag::List(extra.collect())));
        }
        let mob = |e: &Tag| {
            let part = |k: &str| e.get(k).cloned().with_context(|| format!("a mob without {k}"));
            Ok(Tag::Compound(vec![("pos".into(), part("pos")?), ("at".into(), part("blockPos")?), ("nbt".into(), part("nbt")?.slim())]))
        };
        let mobs = t.list("entities").iter().map(mob).collect::<Result<Vec<_>>>()?;
        if !mobs.is_empty() {
            out.push(("entities".into(), Tag::List(mobs)));
        }
        Ok(Tag::Compound(out))
    }
}
