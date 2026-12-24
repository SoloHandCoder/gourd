//! Fish, tadpoles, axolotls and sulfur cubes in buckets, with their name, looks and health.
use super::save::show;
use super::{interact, looks, spawn_with};
use crate::components::ItemExt;
use crate::entity::{Body, Entity, EntityId, Vec3};
use crate::server::Server;
use gourd_data::{component as c, entity as e, id_of, metadata as md};
use gourd_protocol::{ItemStack, Nbt};
use gourd_world::Dim;

/// Switches vanilla keeps in the bucket, if they are on.
const FLAGS: [&str; 5] = ["NoAI", "Silent", "NoGravity", "Glowing", "Invulnerable"];
const SALMONS: [&str; 3] = ["small", "medium", "large"];
const AXOLOTLS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
/// By base (0 small, 1 large) and number.
const PATTERNS: [[&str; 6]; 2] =
    [["kob", "sunstreak", "snooper", "dasher", "brinely", "spotty"], ["flopper", "stripey", "glitter", "blockfish", "betty", "clayfish"]];
const COLORS: [&str; 16] = [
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

/// The bucket an animal goes into, if there is one for it.
pub fn caught(x: &Entity) -> Option<ItemStack> {
    let (b, m) = (&x.body, x.mob()?);
    let mut full = ItemStack::new(id_of("item", &format!("{}_bucket", b.ty().name))?, 1);
    if let Some(name) = &m.name {
        full.set_data(c::CUSTOM_NAME, name.to_nbt());
    }
    let word = |list: &[&str], i: i32| Nbt::from(list.get(i as usize).copied().unwrap_or(list[0]));
    let v = m.look.variant;
    match b.kind {
        e::SALMON => full.set_data(c::SALMON_SIZE, word(&SALMONS, v)),
        e::AXOLOTL => full.set_data(c::AXOLOTL_VARIANT, word(&AXOLOTLS, v)),
        e::TROPICAL_FISH => {
            full.set_data(c::TROPICAL_FISH_PATTERN, word(&PATTERNS[(v & 1) as usize], v >> 8 & 255));
            full.set_data(c::TROPICAL_FISH_BASE_COLOR, word(&COLORS, v >> 16 & 255));
            full.set_data(c::TROPICAL_FISH_PATTERN_COLOR, word(&COLORS, v >> 24 & 255));
        }
        _ => {}
    }
    let mut data = Nbt::Compound(vec![]);
    for key in FLAGS.iter().filter(|k| b.nbt.i64(k).unwrap_or(0) != 0) {
        data.set(key, true);
    }
    if m.persistent && b.nbt.i64("FromBucket").unwrap_or(0) == 0 {
        data.set("PersistenceRequired", true);
    }
    data.set("Health", m.health);
    match b.kind {
        e::AXOLOTL => data.set("Age", m.age),
        e::TADPOLE => data.set("Age", b.nbt.i64("Age").unwrap_or(0) as i32),
        e::SULFUR_CUBE => data.set("age", m.age),
        _ => {}
    }
    full.set_data(c::BUCKET_ENTITY_DATA, data);
    Some(full)
}

/// Lets out what is in a bucket. `None` if nothing is.
pub fn release(s: &mut Server, dim: Dim, pos: Vec3, bucket: &ItemStack) -> Option<EntityId> {
    let kind = bucket.name().strip_suffix("_bucket").and_then(|n| id_of("entity_type", n)).filter(|k| *k != e::PLAYER)?;
    let data = bucket.data(c::BUCKET_ENTITY_DATA).unwrap_or(Nbt::Compound(vec![]));
    let word = |list: &[&str], id| list.iter().position(|w| bucket.text(id).is_some_and(|t| gourd_data::strip_ns(&t) == *w)).map(|i| i as i32);
    spawn_with(s, dim, pos, kind, |b, m| {
        m.name = bucket.data(c::CUSTOM_NAME).map(|n| interact::text(&n)).or(m.name.take());
        let base = |b: &Body| b.nbt.i64("Age").unwrap_or(0);
        match kind {
            e::SALMON => m.look.variant = word(&SALMONS, c::SALMON_SIZE).unwrap_or(m.look.variant),
            e::AXOLOTL => m.look.variant = word(&AXOLOTLS, c::AXOLOTL_VARIANT).unwrap_or(m.look.variant),
            e::TROPICAL_FISH => {
                let pattern = (0..2).find_map(|n| Some(n | word(&PATTERNS[n as usize], c::TROPICAL_FISH_PATTERN)? << 8));
                let colors = (word(&COLORS, c::TROPICAL_FISH_BASE_COLOR), word(&COLORS, c::TROPICAL_FISH_PATTERN_COLOR));
                if let (Some(p), (Some(x), Some(y))) = (pattern, colors) {
                    m.look.variant = p | x << 16 | y << 24;
                }
            }
            e::TADPOLE => b.nbt.set("Age", data.i64("Age").unwrap_or(base(b)) as i32),
            _ => {}
        }
        if let Some(age) = data.i64(if kind == e::SULFUR_CUBE { "age" } else { "Age" }).filter(|_| matches!(kind, e::AXOLOTL | e::SULFUR_CUBE)) {
            m.age = age.clamp(-24000, 24000) as i32;
        }
        if kind == e::SULFUR_CUBE {
            m.look.size = if m.age < 0 { 1 } else { m.look.size.max(2) };
        }
        looks::resize(b, m);
        for key in FLAGS.iter().filter(|k| data.i64(k).unwrap_or(0) != 0) {
            b.nbt.set(key, true);
        }
        b.nbt.set(if kind == e::SULFUR_CUBE { "from_bucket" } else { "FromBucket" }, true);
        let field = match kind {
            e::AXOLOTL => md::AXOLOTL_FROM_BUCKET,
            e::SULFUR_CUBE => md::SULFUR_CUBE_FROM_BUCKET,
            _ => md::ABSTRACT_FISH_FROM_BUCKET,
        };
        b.meta.set(field, |p| p.bool(true));
        // it was somebody's: it stays
        m.persistent = true;
        m.health = data.f64("Health").filter(|h| h.is_finite() && *h > 0.0).map_or(m.max, |h| (h as f32).min(m.max));
        m.changed = true;
        show(b);
    })
}
