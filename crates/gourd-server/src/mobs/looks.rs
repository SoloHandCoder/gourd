//! Appearance: variants, colours, sizes, equipment, and writing all of it to entity metadata.
use super::Mob;
use crate::entity::Body;
use gourd_data::{VARIANTS, entity as e, id_of, in_tag, item, metadata as md, name_of, registry, strip_ns};
use gourd_protocol::ItemStack;
use rand::random_range;
use serde_json::Value;

/// What makes individuals of a kind look different.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// Breed: an id in the kind's `*_variant` registry, or the number vanilla uses (horses, rabbits, parrots, foxes...).
    pub variant: i32,
    /// Id in the kind's `*_sound_variant` registry.
    pub voice: i32,
    /// Wool or collar colour, 0-15.
    pub color: u8,
    pub sheared: bool,
    /// Slimes: 1, 2 or 4. Phantoms: 0 and up.
    pub size: i32,
}
impl Default for Look {
    fn default() -> Self {
        Self { variant: 0, voice: 0, color: 0, sheared: false, size: 1 }
    }
}

/// Registry of data driven variants of a kind, with the metadata field that shows it.
pub fn variant_registry(kind: u16) -> Option<(&'static str, (u8, u8))> {
    Some(match kind {
        e::COW => ("cow_variant", md::COW_DATA_VARIANT_ID),
        e::PIG => ("pig_variant", md::PIG_DATA_VARIANT_ID),
        e::CHICKEN => ("chicken_variant", md::CHICKEN_DATA_VARIANT_ID),
        e::CAT => ("cat_variant", md::CAT_DATA_VARIANT_ID),
        e::WOLF => ("wolf_variant", md::WOLF_DATA_VARIANT_ID),
        e::FROG => ("frog_variant", md::FROG_DATA_VARIANT_ID),
        e::ZOMBIE_NAUTILUS => ("zombie_nautilus_variant", md::ZOMBIE_NAUTILUS_DATA_VARIANT_ID),
        _ => return None,
    })
}
pub fn voice_registry(kind: u16) -> Option<(&'static str, (u8, u8))> {
    Some(match kind {
        e::COW => ("cow_sound_variant", md::COW_DATA_SOUND_VARIANT_ID),
        e::PIG => ("pig_sound_variant", md::PIG_DATA_SOUND_VARIANT_ID),
        e::CHICKEN => ("chicken_sound_variant", md::CHICKEN_DATA_SOUND_VARIANT_ID),
        e::CAT => ("cat_sound_variant", md::CAT_DATA_SOUND_VARIANT_ID),
        e::WOLF => ("wolf_sound_variant", md::WOLF_DATA_SOUND_VARIANT_ID),
        _ => return None,
    })
}
/// The variant that lives in a biome. Ones without a biome of their own are the fallback.
fn native(list: &str, biome: u16) -> i32 {
    let fits = |v: &Value| match v.as_str() {
        Some(t) if t.starts_with('#') => in_tag("worldgen/biome", strip_ns(&t[1..]), biome),
        Some(b) => strip_ns(b) == name_of("worldgen/biome", biome),
        None => false,
    };
    let all: Vec<(&String, &Value)> = VARIANTS[list].as_object().map_or(vec![], |o| o.iter().collect());
    let own: Vec<_> = all.iter().filter(|v| fits(v.1)).collect();
    let rest: Vec<_> = all.iter().filter(|v| v.1.is_null()).collect();
    let pool = if own.is_empty() { rest } else { own };
    if pool.is_empty() {
        return 0;
    }
    id_of(list, strip_ns(pool[random_range(0..pool.len())].0)).unwrap_or(0) as i32
}
/// Picks from (weight, value) pairs.
fn pick(list: &[(i32, i32)]) -> i32 {
    let mut n = random_range(0..list.iter().map(|l| l.0).sum::<i32>());
    list.iter()
        .find(|l| {
            n -= l.0;
            n < 0
        })
        .map_or(0, |l| l.1)
}

/// Gives a new mob the looks, equipment and attributes it would have when spawning naturally in `biome`.
pub fn randomize(b: &mut Body, m: &mut Mob, biome: u16, difficulty: i32) {
    let (cold, desert) = (in_tag("worldgen/biome", "spawns_white_rabbits", biome), in_tag("worldgen/biome", "spawns_gold_rabbits", biome));
    if let Some((list, _)) = variant_registry(b.kind) {
        m.look.variant = native(list, biome);
    }
    if let Some((list, _)) = voice_registry(b.kind) {
        m.look.voice = random_range(0..registry(list).len().max(1)) as i32;
    }
    m.look.color = 14;
    let monster = b.ty().category == "monster";
    let zombie = b.ty().supers.contains(&"Zombie");
    match b.kind {
        e::SHEEP => m.look.color = pick(&[(5, 15), (5, 7), (5, 8), (3, 12), (82, 0)]) as u8,
        e::RABBIT => {
            m.look.variant = match () {
                _ if cold => pick(&[(80, 1), (20, 3)]),
                _ if desert => 4,
                _ => pick(&[(50, 0), (40, 5), (10, 2)]),
            }
        }
        e::HORSE => m.look.variant = random_range(0..7) | random_range(0..5) << 8,
        e::LLAMA | e::TRADER_LLAMA => {
            m.look.variant = random_range(0..4);
            if b.nbt.get("Strength").is_none() {
                b.nbt.set("Strength", crate::cargo::random_strength());
            }
        }
        e::PARROT => m.look.variant = random_range(0..5),
        e::AXOLOTL => m.look.variant = random_range(0..4),
        e::FOX => m.look.variant = in_tag("worldgen/biome", "spawns_snow_foxes", biome) as i32,
        e::MOOSHROOM => m.look.variant = 0,
        e::PANDA => m.look.variant = pick(&[(7, 0), (1, 1), (1, 2), (1, 3), (2, 5), (3, 4), (1, 6)]),
        e::SALMON => m.look.variant = pick(&[(30, 0), (50, 1), (15, 2)]),
        // shape, pattern and two colours
        e::TROPICAL_FISH => m.look.variant = random_range(0..2) | random_range(0..6) << 8 | random_range(0..16) << 16 | random_range(0..16) << 24,
        e::SLIME | e::MAGMA_CUBE => m.look.size = 1 << random_range(0..3),
        e::SULFUR_CUBE => m.look.size = random_range(1..=2),
        e::PHANTOM => m.look.size = 0,
        e::VILLAGER | e::ZOMBIE_VILLAGER => m.villager = Some(Box::new(super::trade::Villager::new(biome))),
        e::WANDERING_TRADER => m.villager = Some(Box::new(super::trade::Villager::wandering())),
        _ => {}
    }
    if b.ty().supers.contains(&"AbstractHorse") && !matches!(b.kind, e::SKELETON_HORSE | e::CAMEL | e::CAMEL_HUSK) {
        // three dice each, so extremes are rare
        let health = 15 + random_range(0..=8) + random_range(0..=9);
        b.attributes.insert("max_health", health as f64);
        if b.kind == e::HORSE {
            let dice = || rand::random::<f64>() + rand::random::<f64>() + rand::random::<f64>();
            b.attributes.insert("movement_speed", (0.45 + dice() * 0.3) * 0.25);
            b.attributes.insert("jump_strength", 0.4 + dice() * 0.2);
        }
    }
    if (zombie || matches!(b.kind, e::PIGLIN | e::ZOMBIFIED_PIGLIN | e::ZOGLIN)) && random_range(0..20) == 0 {
        m.small = true;
    } else if b.ty().supers.contains(&"AgeableMob") && !monster && random_range(0..20) == 0 {
        m.make_baby();
    }
    equip(b, difficulty);
    resize(b, m);
    m.health = m.max;
}

/// Weapons and, sometimes, armour.
fn equip(b: &mut Body, difficulty: i32) {
    let one = |id: u16| ItemStack::new(id, 1);
    let sword = |p: f64| rand::random::<f64>() < p;
    let hand = match b.kind {
        e::SKELETON | e::STRAY | e::BOGGED | e::PARCHED | e::ILLUSIONER => item::BOW,
        e::WITHER_SKELETON => item::STONE_SWORD,
        e::PILLAGER => item::CROSSBOW,
        e::VINDICATOR => item::IRON_AXE,
        e::PIGLIN_BRUTE => item::GOLDEN_AXE,
        e::PIGLIN if rand::random() => item::CROSSBOW,
        e::PIGLIN | e::ZOMBIFIED_PIGLIN => item::GOLDEN_SWORD,
        e::VEX => item::IRON_SWORD,
        e::DROWNED if sword(0.0625) => item::TRIDENT,
        e::DROWNED if sword(0.04) => item::FISHING_ROD,
        e::ZOMBIE | e::HUSK | e::ZOMBIE_VILLAGER if sword(if difficulty == 3 { 0.05 } else { 0.01 }) => {
            if sword(0.33) {
                item::IRON_SWORD
            } else {
                item::IRON_SHOVEL
            }
        }
        _ => 0,
    };
    if hand != 0 {
        b.equipment[0] = one(hand);
    }
    let wears = b.ty().supers.contains(&"Zombie") || b.ty().supers.contains(&"AbstractSkeleton");
    if !wears || matches!(b.kind, e::WITHER_SKELETON | e::ZOMBIFIED_PIGLIN) || !sword(0.05 * difficulty as f64) {
        return;
    }
    let tiers = [
        [item::LEATHER_BOOTS, item::LEATHER_LEGGINGS, item::LEATHER_CHESTPLATE, item::LEATHER_HELMET],
        [item::COPPER_BOOTS, item::COPPER_LEGGINGS, item::COPPER_CHESTPLATE, item::COPPER_HELMET],
        [item::GOLDEN_BOOTS, item::GOLDEN_LEGGINGS, item::GOLDEN_CHESTPLATE, item::GOLDEN_HELMET],
        [item::CHAINMAIL_BOOTS, item::CHAINMAIL_LEGGINGS, item::CHAINMAIL_CHESTPLATE, item::CHAINMAIL_HELMET],
        [item::IRON_BOOTS, item::IRON_LEGGINGS, item::IRON_CHESTPLATE, item::IRON_HELMET],
        [item::DIAMOND_BOOTS, item::DIAMOND_LEGGINGS, item::DIAMOND_CHESTPLATE, item::DIAMOND_HELMET],
    ];
    let tier = random_range(0..3) + (0..3).filter(|_| sword(0.11)).count();
    for i in (0..4).rev() {
        b.equipment[2 + i] = one(tiers[tier.min(5)][i]);
        if sword(if difficulty == 3 { 0.1 } else { 0.25 }) {
            break;
        }
    }
}

/// Size of the body and the attributes that depend on it.
pub fn resize(b: &mut Body, m: &mut Mob) {
    let size = m.look.size.max(1) as f64;
    b.scale = 1.0;
    match b.kind {
        e::SLIME | e::MAGMA_CUBE | e::SULFUR_CUBE => {
            b.scale = size;
            b.attributes.insert("max_health", if b.kind == e::SULFUR_CUBE { 4.0 * size } else { size * size });
            b.attributes.insert("attack_damage", size + if b.kind == e::MAGMA_CUBE { 2.0 } else { 0.0 });
        }
        e::PHANTOM => {
            b.scale = 1.0 + 0.15 * m.look.size as f64;
            b.attributes.insert("attack_damage", 6.0 + m.look.size as f64);
        }
        e::ARMOR_STAND if b.nbt.i64("Small") == Some(1) => b.scale = 0.5,
        e::WOLF if m.tame => drop(b.attributes.insert("max_health", 40.0)),
        _ => {}
    }
    if m.baby() {
        b.scale *= if b.kind == e::TURTLE { 0.3 } else { 0.5 };
    }
    m.max = b.attribute("max_health") as f32;
    m.health = m.health.min(m.max);
}

/// Writes everything that shows into the metadata.
pub fn sync(b: &mut Body, m: &mut Mob) {
    resize(b, m);
    let is = |class: &str| b.ty().supers.contains(&class);
    let (variant, color, baby) = (m.look.variant, m.look.color, m.baby());
    let (ageable, tamable, horse) = (is("AgeableMob"), is("TamableAnimal"), is("AbstractHorse"));
    let k = &mut b.meta;
    k.set(md::LIVING_ENTITY_DATA_HEALTH_ID, |p| p.f32(m.health));
    k.set(md::ENTITY_DATA_CUSTOM_NAME, |p| p.option(m.name.as_ref(), |p, n| p.text(n)));
    if let Some((_, field)) = variant_registry(b.kind) {
        k.set(field, |p| p.varint(variant));
    }
    if let Some((_, field)) = voice_registry(b.kind) {
        k.set(field, |p| p.varint(m.look.voice));
    }
    if ageable {
        k.set(md::AGEABLE_MOB_DATA_BABY_ID, |p| p.bool(baby));
    }
    if tamable {
        k.set(md::TAMABLE_ANIMAL_DATA_FLAGS_ID, |p| p.u8(m.sitting as u8 | (m.tame as u8) << 2));
        k.set(md::TAMABLE_ANIMAL_DATA_OWNERUUID_ID, |p| p.option(m.owner, |p, o| p.uuid(o)));
    }
    if horse {
        k.set_bit(md::ABSTRACT_HORSE_DATA_ID_FLAGS, 1, m.tame);
    }
    let field = match b.kind {
        e::HORSE => Some(md::HORSE_DATA_ID_TYPE_VARIANT),
        e::LLAMA | e::TRADER_LLAMA => Some(md::LLAMA_DATA_VARIANT_ID),
        e::PARROT => Some(md::PARROT_DATA_VARIANT_ID),
        e::RABBIT => Some(md::RABBIT_DATA_TYPE_ID),
        e::AXOLOTL => Some(md::AXOLOTL_DATA_VARIANT),
        e::FOX => Some(md::FOX_DATA_TYPE_ID),
        e::MOOSHROOM => Some(md::MUSHROOM_COW_DATA_TYPE),
        e::SALMON => Some(md::SALMON_DATA_TYPE),
        e::TROPICAL_FISH => Some(md::TROPICAL_FISH_DATA_ID_TYPE_VARIANT),
        _ => None,
    };
    if let Some(f) = field {
        k.set(f, |p| p.varint(variant));
    }
    match b.kind {
        e::SHEEP => k.set(md::SHEEP_DATA_WOOL_ID, |p| p.u8(color | (m.look.sheared as u8) << 4)),
        e::WOLF => k.set(md::WOLF_DATA_COLLAR_COLOR, |p| p.varint(color as i32)),
        e::CAT => k.set(md::CAT_DATA_COLLAR_COLOR, |p| p.varint(color as i32)),
        e::PANDA => {
            k.set(md::PANDA_MAIN_GENE_ID, |p| p.u8(variant as u8));
            k.set(md::PANDA_HIDDEN_GENE_ID, |p| p.u8(variant as u8));
        }
        e::SLIME | e::MAGMA_CUBE | e::SULFUR_CUBE => k.set(md::ABSTRACT_CUBE_MOB_ID_SIZE, |p| p.varint(m.look.size)),
        e::PHANTOM => k.set(md::PHANTOM_ID_SIZE, |p| p.varint(m.look.size)),
        e::CREEPER => {
            k.set(md::CREEPER_DATA_IS_POWERED, |p| p.bool(m.powered));
            k.set(md::CREEPER_DATA_IS_IGNITED, |p| p.bool(m.ignited));
        }
        e::ZOMBIE | e::HUSK | e::DROWNED | e::ZOMBIE_VILLAGER | e::ZOMBIFIED_PIGLIN | e::FROSTBITE => {
            k.set(md::ZOMBIE_DATA_BABY_ID, |p| p.bool(m.small))
        }
        e::PIGLIN => k.set(md::PIGLIN_DATA_BABY_ID, |p| p.bool(m.small)),
        e::ZOGLIN => k.set(md::ZOGLIN_DATA_BABY_ID, |p| p.bool(m.small)),
        e::SNOW_GOLEM => k.set(md::SNOW_GOLEM_DATA_PUMPKIN_ID, |p| p.u8(if m.look.sheared { 0 } else { 16 })),
        e::BOGGED => k.set(md::BOGGED_DATA_SHEARED, |p| p.bool(m.look.sheared)),
        e::BEE => k.set_bit(md::BEE_DATA_FLAGS_ID, 2, m.ai.stung > 0),
        _ => {}
    }
    if let Some(v) = &m.villager {
        let field = match b.kind {
            e::VILLAGER => md::VILLAGER_DATA_VILLAGER_DATA,
            e::ZOMBIE_VILLAGER => {
                k.set(md::ZOMBIE_VILLAGER_DATA_CONVERTING_ID, |p| p.bool(m.cure.is_some()));
                md::ZOMBIE_VILLAGER_DATA_VILLAGER_DATA
            }
            _ => return,
        };
        k.set(field, |p| p.varint(v.home as i32).varint(v.profession as i32).varint(v.level));
    }
}
