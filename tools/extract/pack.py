"""Packs the generator + extractor output into data/*.json and generated Rust constants."""
import glob, gzip, json, os, re, struct, sys, zipfile

ver, gen, ex, root = sys.argv[1:5]
data = os.path.join(gen, "data/minecraft")
out = os.path.join(root, "data")
os.makedirs(out, exist_ok=True)
strip = lambda s: s.removeprefix("minecraft:")


def save(name, obj):
    with open(os.path.join(out, name), "w") as f:
        json.dump(obj, f, separators=(",", ":"), sort_keys=False)


def tree(folder):
    """{path without extension: json} for a data folder, sorted so ids are stable"""
    base = os.path.join(data, folder)
    files = sorted(glob.glob(base + "/**/*.json", recursive=True))
    return {os.path.relpath(f, base)[:-5]: json.load(open(f)) for f in files}


reg = json.load(open(os.path.join(gen, "reports/registries.json")))
static = {strip(k): [strip(n) for n, _ in sorted(v["entries"].items(), key=lambda e: e[1]["protocol_id"])] for k, v in reg.items()}

# Registries the client expects during configuration, in vanilla order (RegistryDataLoader.SYNCHRONIZED_REGISTRIES).
SYNCED = """worldgen/biome chat_type trim_pattern trim_material wolf_variant wolf_sound_variant pig_variant pig_sound_variant
frog_variant cat_variant cat_sound_variant cow_variant cow_sound_variant chicken_variant chicken_sound_variant zombie_nautilus_variant
painting_variant sulfur_cube_archetype dimension_type damage_type banner_pattern enchantment jukebox_song instrument test_environment
test_instance dialog world_clock timeline decorated_pot_pattern block_transformer worldgen/block_state_provider block_sound_set dispense_behavior""".split()
dynamic = {r: list(tree(r)) for r in SYNCED}
save("registries.json", {"static": static, "dynamic": dynamic})

tags = {}
for r in list(static) + SYNCED:
    raw = tree("tags/" + r)
    ids = {n: i for i, n in enumerate(static.get(r) or dynamic[r])}

    def resolve(name, seen=()):
        res = []
        for v in raw[name]["values"]:
            v, need = (v["id"], v.get("required", True)) if isinstance(v, dict) else (v, True)
            if v.startswith("#"):
                res += resolve(strip(v[1:]), seen + (name,))
            elif strip(v) in ids:
                res.append(ids[strip(v)])
            elif need:
                raise SystemExit(f"tag {r}/{name}: unknown {v}")
        return list(dict.fromkeys(res))

    if raw:
        tags[r] = {n: resolve(n) for n in raw}
save("tags.json", tags)

# Names commands complete that clients don't know the registries of.
save("names.json", {"structure": list(tree("worldgen/structure")) + ["#" + t for t in tree("tags/worldgen/structure")],
                    "template_pool": list(tree("worldgen/template_pool")), "feature": list(tree("worldgen/feature"))})

items = {}
for n in static["item"]:
    items[n] = json.load(open(os.path.join(gen, f"reports/minecraft/components/item/{n}.json")))["components"]
save("items.json", {n: {strip(k): v for k, v in c.items()} for n, c in items.items()})
save("recipes.json", tree("recipe"))
save("advancements.json", tree("advancement"))
save("loot_tables.json", tree("loot_table"))
save("dispense_behaviors.json", tree("dispense_behavior"))
save("damage_types.json", tree("damage_type"))
save("enchantments.json", tree("enchantment"))
save("biomes.json", tree("worldgen/biome"))
save("dimension_types.json", tree("dimension_type"))
# what jukeboxes, goat horns, paintings and trial spawners know about their registry entries
save("devices.json", {r: tree(r) for r in ("jukebox_song", "instrument", "painting_variant", "trial_spawner")})

# Animal variants: {registry: {variant: biome, "#biome tag" or null for no condition}}
variants = {}
for r in SYNCED:
    if r.endswith("_variant") and any("spawn_conditions" in v for v in tree(r).values()):
        cond = lambda v: next((c["condition"].get("biomes") for c in v["spawn_conditions"] if "condition" in c), None)
        variants[r] = {n: cond(v) for n, v in tree(r).items()}
save("variants.json", variants)

# Villager trades: {profession or wandering_trader: [[how many offers, [trades]] per level or set]}
trade, trade_tags = tree("villager_trade"), tree("tags/villager_trade")


def trades(ref):
    if not ref.startswith("#"):
        return [trade[strip(ref)]]
    return [t for v in trade_tags[strip(ref[1:])]["values"] for t in trades(v)]


sets = {}
for path, t in tree("trade_set").items():
    sets.setdefault(path.split("/")[0], []).append([t["amount"], trades(t["trades"])])
save("trades.json", sets)
# Everything the world generator interprets. Namespaces are dropped to keep it small.
wg = {k: tree("worldgen/" + k) for k in ("noise", "material_rule", "material_condition", "carver", "feature", "placed_feature", "block_state_provider", "processor_list")}
wg["density_function"] = {k: v for k, v in tree("worldgen/density_function").items() if not k.startswith(("overworld_amplified", "overworld_large"))}
wg["noise_settings"] = {k: tree("worldgen/noise_settings")[k] for k in ("overworld", "nether", "end")}
for s in wg["noise_settings"].values():
    s.pop("debug_functions", None)


def climate(dim):
    """Biome parameter list as index rows into tables, it is very repetitive: [biome, one span per axis..., offset]"""
    names, spans, rows = {}, {}, []
    for b in json.load(open(os.path.join(gen, f"reports/biome_parameters/minecraft/{dim}.json")))["biomes"]:
        v = [b["parameters"][a] for a in "temperature humidity continentalness erosion depth weirdness offset".split()]
        rows += [names.setdefault(b["biome"], len(names)), *(spans.setdefault(tuple(x if isinstance(x, list) else (x, x)), len(spans)) for x in v)]
    return {"biomes": list(names), "spans": list(spans), "rows": rows}


wg["structure"] = tree("worldgen/structure")
wg["structure_set"] = tree("worldgen/structure_set")
raw = tree("tags/worldgen/structure")


def members(tag):
    return list(dict.fromkeys(n for v in raw[tag]["values"] for n in (members(strip(v[1:])) if v[0] == "#" else [v])))


wg["structure_tag"] = {t: members(t) for t in raw}


def element(e):
    """[kind, template, processors, projection], or a list of those"""
    kind = strip(e["element_type"]).removesuffix("_pool_element")
    if kind == "list":
        return [kind, [element(x) for x in e["elements"]], None, e["projection"]]
    p = e.get("processors")
    return [kind, e.get("location") or e.get("feature"), None if isinstance(p, dict) and not p["processors"] else p, e.get("projection")]


wg["template_pool"] = {k: [p["fallback"], [[e["weight"], *element(e["element"])] for e in p["elements"]]] for k, p in tree("worldgen/template_pool").items()}
wg["biome_parameters"] = {d: climate(d) for d in ("overworld", "nether")}
save("worldgen.json", json.loads(json.dumps(wg).replace("minecraft:", "")))


def read_nbt(b):
    """Python values with the type numbers of numbers: (type, value)"""
    at = 0

    def num(f):
        nonlocal at
        v = struct.unpack_from(">" + f, b, at)[0]
        at += struct.calcsize(">" + f)
        return v

    def raw(n):
        nonlocal at
        at += n
        return b[at - n:at]

    def value(t):
        if t <= 6:
            return t, num("_bhiqfd"[t])
        if t == 7:
            return t, raw(num("i"))
        if t == 8:
            return t, raw(num("H"))
        if t == 9:
            e = num("b")
            return t, [value(e) for _ in range(num("i"))]
        if t in (11, 12):
            return t, [num("iq"[t - 11]) for _ in range(num("i"))]
        d = {}
        while e := num("b"):
            k = raw(num("H")).decode()
            d[k] = value(e)
        return t, d

    t = num("b")
    raw(num("H"))
    return value(t)


def write_nbt(v):
    t, v = v
    if t <= 6:
        return struct.pack(">" + "_bhiqfd"[t], v)
    if t == 7:
        return struct.pack(">i", len(v)) + bytes(v)
    if t == 8:
        return struct.pack(">H", len(v)) + v
    if t == 9:
        return struct.pack(">bi", v[0][0] if v else 0, len(v)) + b"".join(map(write_nbt, v))
    if t in (11, 12):
        return struct.pack(f">i{len(v)}{'iq'[t - 11]}", len(v), *v)
    return b"".join(struct.pack(">bH", x[0], len(k)) + k.encode() + write_nbt(x) for k, x in v.items()) + b"\0"


# Building blocks of structures: every distinct state once, blocks run-length encoded in the order y, x, z.
TEMPLATES = "ancient_city abandoned_camp bastion desert_well fossil end_city igloo nether_fossils pillager_outpost ruined_portal shipwreck spring trail_ruins trial_chambers underwater_ruin village woodland_mansion".split()
# Left from old versions, or the same as when missing.
USELESS = """UUID Dimension HandItems ArmorItems HurtByTimestamp HurtTime DeathTime FallFlying PortalCooldown Leashed OwnerUUID TimeInOverworld AbsorptionAmount
Air Fire OnGround Invulnerable fall_distance attributes Motion RecipesUsed lit_total_time cooking_time_spent cooking_total_time lit_time_remaining CookingTimes CookingTotalTimes""".split()
states = {}


def slim(d):
    return 10, {k: v for k, v in d.items() if k not in USELESS and not (k in ("Items", "components", "patterns", "Brain", "Gossips", "Inventory") and len(v[1]) == 0)}


def varint(n):
    o = []
    while n > 127:
        o.append(n & 127 | 128)
        n >>= 7
    return o + [n]


def template(raw):
    t = read_nbt(raw)[1]
    size = [v for _, v in t["size"][1]]
    palettes = [t["palette"]] if "palette" in t else t["palettes"][1]
    cells, extra = [0] * (size[0] * size[1] * size[2]), []
    for _, b in t["blocks"][1]:
        x, y, z = [v for _, v in b["pos"][1]]
        i = (y * size[0] + x) * size[2] + z
        cells[i] = b["state"][1] + 1
        if "nbt" in b:
            extra.append((10, {"at": (3, i), "nbt": slim(b["nbt"][1])}))

    def state(s):
        p = ",".join(f"{k}={v[1].decode()}" for k, v in s.get("Properties", s.get("properties", (10, {})))[1].items())
        name = strip(s.get("Name", s.get("id"))[1].decode()) + (f"[{p}]" if p else "")
        return states.setdefault(name, len(states))

    runs, i = [], 0
    while i < len(cells):
        j = i
        while j < len(cells) and cells[j] == cells[i]:
            j += 1
        runs += varint(cells[i]) + varint(j - i)
        i = j
    o = {"size": (11, size), "palettes": (9, [(11, [state(s) for _, s in p[1]]) for p in palettes]), "blocks": (7, bytes(runs))}
    if extra:
        o["extra"] = (9, sorted(extra, key=lambda e: e[1]["at"][1]))
    if t["entities"][1]:
        o["entities"] = (9, [(10, {"pos": e["pos"], "at": e["blockPos"], "nbt": slim(e["nbt"][1])}) for _, e in t["entities"][1]])
    return 10, o


with zipfile.ZipFile(glob.glob(os.path.join(gen, "../versions/*/server-*.jar"))[0]) as jar:
    base = "data/minecraft/structure/"
    names = sorted(n for n in jar.namelist() if n.endswith(".nbt") and n.removeprefix(base).split("/")[0] in TEMPLATES)
    templates = {n[len(base):-4]: template(gzip.decompress(jar.read(n))) for n in names}
root_tag = 10, {"states": (9, [(8, s.encode()) for s in states]), "templates": (10, templates)}
with open(os.path.join(out, "structures.nbt.gz"), "wb") as f:
    f.write(gzip.compress(b"\n\0\0" + write_nbt(root_tag), 9, mtime=0))
for f in ("blocks.json", "entities.json", "serializers.json", "instruments.json", "map_colors.json"):
    save(f, json.load(open(os.path.join(ex, f))))

# block states a tool or honeycomb turns into others: item -> [{from: to, ...}] with sound, particle and conditions
transforms = {}
for tool, entries in tree("block_transformer").items():
    transforms[tool] = []
    for e in entries:
        blocks_to, need_air = {}, False
        for r in e["block_state_provider"]["rules"]:
            cond = r["if_true"].get("predicates") or [r["if_true"]]
            need_air |= len(cond) > 1
            key = cond[0].get("blocks") or "#" + cond[0]["tag"]
            to = r["then"].get("source", r["then"])["id"]
            for k in key if isinstance(key, list) else [key]:
                blocks_to[k.replace("minecraft:", "")] = strip(to)
        transforms[tool].append({"blocks": blocks_to, "need_air": need_air, "sound": strip(e["sound"]), "particle": e.get("particle", ""),
                                 "not_below": "down" in e.get("disallowed_faces", []), "loot": strip(e.get("loot", ""))})
sound_sets = {n: {strip(k): strip(v) if isinstance(v, str) else v for k, v in s.items()} for n, s in tree("block_sound_set").items()}
save("block_extra.json", {"sound_sets": sound_sets, "transforms": transforms,
                          "blocks": {k: v for k, v in json.load(open(os.path.join(ex, "block_extra.json"))).items() if v}})

packets = json.load(open(os.path.join(gen, "reports/packets.json")))
blocks = json.load(open(os.path.join(ex, "blocks.json")))["blocks"]


def ident(n):
    n = re.sub(r"[^a-z0-9]+", "_", n.lower()).upper()
    return "_" + n if n[0].isdigit() else n


v = json.loads(os.popen(f"unzip -p '{os.path.join(gen, '../../server.jar')}' version.json").read())
o = ["// Generated by tools/extract/pack.py. Do not edit.", "",
     f'pub const VERSION: &str = "{v["id"]}";', f'pub const PROTOCOL: i32 = {v["protocol_version"]};',
     f'pub const DATA_VERSION: i32 = {v["world_version"]};', f'pub const DATA_PACK_FORMAT: i32 = {v["pack_version"]["data_major"]};', ""]


def consts(mod, doc, ty, pairs):
    o.append(f"/// {doc}\npub mod {mod} {{")
    o.extend(f"    pub const {ident(n)}: {ty} = {i};" for n, i in pairs)
    o.append("}\n")


consts("block", "Block ids (registry index, not block state ids).", "u16", [(b["name"], i) for i, b in enumerate(blocks)])
consts("state", "Default block state id of every block.", "u16", [(b["name"], b["default"]) for b in blocks])
for m, r, d in [("item", "item", "Item ids"), ("entity", "entity_type", "Entity type ids"), ("sound", "sound_event", "Sound event ids"),
                ("particle", "particle_type", "Particle ids"), ("menu", "menu", "Menu type ids"), ("effect", "mob_effect", "Mob effect ids"),
                ("attribute", "attribute", "Attribute ids"), ("component", "data_component_type", "Item data component ids"),
                ("block_entity", "block_entity_type", "Block entity type ids"), ("game_event", "game_event", "Game event ids")]:
    consts(m, d + ".", "u16", [(n, i) for i, n in enumerate(static[r])])
for m, r in [("biome", "worldgen/biome"), ("damage_type", "damage_type"), ("dimension_type", "dimension_type"), ("enchantment", "enchantment")]:
    consts(m, f"Ids of the synced `{r}` registry.", "u16", [(n, i) for i, n in enumerate(dynamic[r])])
consts("serializer", "Entity metadata serializer ids.", "u8", [(n, i) for i, n in json.load(open(os.path.join(ex, "serializers.json")))])
md = {}
for e in json.load(open(os.path.join(ex, "entities.json"))):
    for i, s, n in e["metadata"]:
        md[re.sub(r"(?<=[a-z])(?=[A-Z])", "_", n)] = f"({i}, {s})"
consts("metadata", "Entity metadata fields as (index, serializer id), named after the declaring class.", "(u8, u8)", sorted(md.items()))
o.append("/// Packet ids, by state and direction.\npub mod packet {")
for st, dirs in packets.items():
    for d, ps in dirs.items():
        o.append(f"    pub mod {st}_{'c2s' if d == 'serverbound' else 's2c'} {{")
        for n, p in sorted(ps.items(), key=lambda e: e[1]["protocol_id"]):
            o.append(f"        pub const {ident(strip(n))}: i32 = {p['protocol_id']};")
        o.append("    }")
o.append("    /// Names in the order of their numbers.\n    pub const NAMES: &[(&str, &[&str])] = &[")
for st, dirs in packets.items():
    for d, ps in dirs.items():
        names = ", ".join(f'"{strip(n)}"' for n, _ in sorted(ps.items(), key=lambda e: e[1]["protocol_id"]))
        o.append(f"        (\"{st}_{'c2s' if d == 'serverbound' else 's2c'}\", &[{names}]),")
o.append("    ];\n}")
os.makedirs(os.path.join(root, "crates/gourd-data/src"), exist_ok=True)
open(os.path.join(root, "crates/gourd-data/src/generated.rs"), "w").write("\n".join(o) + "\n")

# English for what the server prints itself: console, log, remote console.
LANG = """advancements. argument. arguments. attribute.name. block.minecraft. advMode. chat.coordinates chat.square_brackets chat.type. clear. command commands. death. disconnect. effect.minecraft. enchantment.level. enchantment.minecraft.
entity.minecraft. entity.not_summonable gameMode. item.minecraft. multiplayer. options.difficulty. parsing. permissions. sleep. slot. snbt. team."""
with zipfile.ZipFile(os.path.join(os.path.dirname(os.path.normpath(ex)), "client.jar")) as jar:
    lang = json.loads(jar.read("assets/minecraft/lang/en_us.json"))
    old = json.loads(jar.read("assets/minecraft/lang/deprecated.json"))
lang = {k: v for k, v in lang.items() if k not in old["removed"]}
lang |= {new: lang.pop(k) for k, new in old["renamed"].items() if k in lang}
save("lang.json", {k: v for k, v in sorted(lang.items()) if k.startswith(tuple(LANG.split())) and not re.match(r"(block|item)\..*\..*\.", k)})
