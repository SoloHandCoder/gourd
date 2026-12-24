//! Players on disk: `players/data/<uuid>.dat`, in the format of vanilla.
//!
//! The compound a player was loaded from stays in [`Player::saved`]; saving replaces the keys known here and keeps the
//! rest. To save more, add it to `read` and `write`.
use crate::effects::Effect;
use crate::entity::EntityId;
use crate::inventory::{Inventory, OFFHAND};
use crate::player::{GameMode, Player};
use crate::server::Server;
use crate::stats::Living;
use crate::survival::{RespawnPoint, Vitals};
use gourd_data::{DATA_VERSION, strip_ns};
use gourd_protocol::{ItemStack, Nbt, compound};
use gourd_world::Dim;

/// Name in the `equipment` compound and slot in our inventory.
const EQUIPMENT: [(&str, usize); 5] = [("head", 5), ("chest", 6), ("legs", 7), ("feet", 8), ("offhand", OFFHAND)];
/// Farthest a player can get from the centre.
const LIMIT: f64 = 3.0e7;

fn path(uuid: uuid::Uuid) -> String {
    format!("players/data/{uuid}.dat")
}
fn numbers<const N: usize>(n: &Nbt, key: &str) -> Option<[f64; N]> {
    let v: Vec<f64> = n.get(key)?.as_list().iter().filter_map(Nbt::as_f64).filter(|v| v.is_finite()).collect();
    v.try_into().ok()
}

impl Server {
    /// Restores saved state (position, inventory...) into a joining player.
    pub(crate) fn load_player(&mut self, p: &mut Player) {
        match self.storage.read_file(&path(p.profile.uuid)) {
            Ok(Some(n)) => {
                read(p, &n);
                p.saved = n;
            }
            Ok(None) => {}
            Err(e) => tracing::error!("data of {} is lost: {e:#}", p.profile.name),
        }
    }
    pub fn save_player(&mut self, id: EntityId) {
        let dead = self.players.get(&id).is_some_and(|p| p.dead);
        let back = dead.then(|| crate::survival::respawn_point(self, id));
        let Some(p) = self.players.get_mut(&id) else { return };
        let mut n = std::mem::replace(&mut p.saved, Nbt::Compound(vec![]));
        write(p, &mut n);
        if let Some((dim, pos, _)) = back {
            // comes back as if the respawn button had been pressed
            n.set("Pos", pos.map(Nbt::from).to_vec());
            n.set("Dimension", format!("minecraft:{}", dim.name()));
            write_vitals(&p.vitals.reborn(), &mut n);
        }
        p.saved = n.clone();
        if let Err(e) = self.storage.write_file(&path(p.profile.uuid), n) {
            tracing::error!("could not save {}: {e:#}", p.profile.name);
        }
        crate::progress::save(self, id);
    }
}

/// Stacks with their slot number, the way vanilla lists containers.
fn write_slots(items: &[ItemStack]) -> Vec<Nbt> {
    let used = items.iter().enumerate().filter(|(_, i)| !i.is_empty());
    used.map(|(s, i)| {
        let mut i = i.to_nbt();
        i.set("Slot", s as i8);
        i
    })
    .collect()
}
fn read_slots(n: Option<&Nbt>, items: &mut [ItemStack]) {
    for i in n.map_or(&[][..], Nbt::as_list) {
        if let Some(slot) = i.i64("Slot").and_then(|s| items.get_mut(usize::try_from(s).ok()?)) {
            *slot = ItemStack::from_nbt(i);
        }
    }
}

fn read(p: &mut Player, n: &Nbt) {
    let dim = Dim::ALL.into_iter().find(|d| n.str("Dimension").map(strip_ns) == Some(d.name()));
    if let (Some(dim), Some(pos)) = (dim, numbers::<3>(n, "Pos")) {
        p.body.dim = dim;
        p.body.pos = pos.map(|c| c.clamp(-LIMIT, LIMIT));
    }
    if let Some([yaw, pitch]) = numbers::<2>(n, "Rotation") {
        (p.body.yaw, p.body.pitch) = (yaw as f32, (pitch as f32).clamp(-90.0, 90.0));
        p.body.head_yaw = p.body.yaw;
    }
    if let Some(t) = n.get("Tags") {
        p.body.nbt.set("Tags", t.clone());
    }
    p.body.on_ground = n.i64("OnGround") == Some(1);
    p.body.fall_distance = n.f64("fall_distance").unwrap_or(0.0);
    if let Some(m) = n.i64("playerGameType").and_then(|m| GameMode::from_id(m as i32)) {
        p.gamemode = m;
    }
    p.flying = n.get("abilities").and_then(|a| a.i64("flying")) == Some(1) && matches!(p.gamemode, GameMode::Creative | GameMode::Spectator);
    p.flying |= p.gamemode == GameMode::Spectator;
    p.seen_credits = n.i64("seenCredits") == Some(1);
    p.body.portal.cooldown = n.i64("PortalCooldown").unwrap_or(0).max(0) as i32;
    p.inventory = read_inventory(n);
    read_slots(n.get("EnderItems"), &mut p.ender_chest);
    p.enchant_seed = n.i64("XpSeed").map_or(p.enchant_seed, |s| s as i32);
    p.warnings = crate::devices::sculk::Warnings::from_nbt(n.get("warden_spawn_tracker"));
    if let Some(b) = n.get("recipeBook") {
        p.progress.recipes = crate::progress::recipes::RecipeBook::from_nbt(b);
    }
    read_vitals(&mut p.vitals, n);
    read_living(&mut p.body.living, n);
    crate::stats::load_attributes(&mut p.body, n);
}
fn write(p: &Player, n: &mut Nbt) {
    let (b, fresh) = (&p.body, Living::default());
    n.set("DataVersion", DATA_VERSION);
    n.set("Dimension", format!("minecraft:{}", b.dim.name()));
    n.set("Pos", b.pos.map(Nbt::from).to_vec());
    n.set("Motion", b.vel.map(Nbt::from).to_vec());
    n.set("Rotation", vec![Nbt::from(b.yaw), Nbt::from(b.pitch)]);
    n.set("OnGround", b.on_ground);
    n.set("fall_distance", b.fall_distance);
    let u = p.profile.uuid.as_u128();
    match b.nbt.get("Tags") {
        Some(t) if !t.as_list().is_empty() => n.set("Tags", t.clone()),
        _ => n.remove("Tags"),
    }
    n.set("UUID", [96, 64, 32, 0].map(|s| (u >> s) as i32).to_vec());
    n.set("playerGameType", p.gamemode as i32);
    let (creative, spectator) = (p.creative(), p.gamemode == GameMode::Spectator);
    let speed = |key: &str, usual: f32| n.get("abilities").and_then(|a| a.f64(key)).map_or(usual, |v| v as f32);
    let (fly, walk) = (speed("flySpeed", 0.05), speed("walkSpeed", 0.1));
    n.set(
        "abilities",
        compound! {
            "invulnerable" => creative || spectator, "flying" => p.flying, "mayfly" => creative || spectator, "instabuild" => creative,
            "mayBuild" => !spectator && p.gamemode != GameMode::Adventure, "flySpeed" => fly, "walkSpeed" => walk
        },
    );
    n.set("seenCredits", p.seen_credits);
    n.set("PortalCooldown", p.body.portal.cooldown);
    write_inventory(&p.inventory, n);
    n.set("EnderItems", write_slots(&p.ender_chest));
    n.set("XpSeed", p.enchant_seed);
    n.set("warden_spawn_tracker", p.warnings.to_nbt());
    n.set("recipeBook", p.progress.recipes.to_nbt());
    write_vitals(&p.vitals, n);
    write_living(if p.dead { &fresh } else { &b.living }, n);
    crate::stats::save_attributes(b, n);
}

/// Everything about a player that is online, as vanilla's data commands show it.
pub fn describe(p: &Player) -> Nbt {
    let mut n = p.saved.clone();
    write(p, &mut n);
    if !p.inventory.held().is_empty() {
        n.set("SelectedItem", p.inventory.held().to_nbt());
    }
    n
}
/// What a full breath is for most.
const AIR: i32 = 300;
pub(crate) fn read_living(l: &mut Living, n: &Nbt) {
    let i = |k: &str| n.i64(k).map(|v| v as i32);
    l.fire = i("Fire").unwrap_or(0).max(0);
    l.air = i("Air").unwrap_or(l.air).clamp(-20, AIR);
    l.frozen = i("TicksFrozen").unwrap_or(0).max(0);
    l.absorption = n.f64("AbsorptionAmount").filter(|a| a.is_finite()).unwrap_or(0.0).max(0.0) as f32;
    let read = |e: &Nbt| {
        let id = gourd_data::id_of("mob_effect", strip_ns(e.str("id")?))?;
        let on = |key: &str| e.i64(key).map(|v| v as u8 & 1);
        let particles = on("show_particles").unwrap_or(1);
        let flags = on("ambient").unwrap_or(0) | particles << 1 | on("show_icon").unwrap_or(particles) << 2;
        let level = e.i64("amplifier").unwrap_or(0).clamp(-128, 255) as u8 as i32;
        Some(Effect { flags, ..Effect::new(id, level, e.i64("duration").unwrap_or(0) as i32) })
    };
    l.effects = n.get("active_effects").map_or(&[][..], Nbt::as_list).iter().filter_map(read).collect();
}
pub(crate) fn write_living(l: &Living, n: &mut Nbt) {
    n.set("Fire", l.fire as i16);
    // some animals hold their breath for longer, which we don't count
    if l.air < AIR || n.i64("Air").is_none_or(|a| a < AIR as i64) {
        n.set("Air", l.air as i16);
    }
    n.set("TicksFrozen", l.frozen);
    n.set("AbsorptionAmount", l.absorption);
    let effect = |e: &Effect| {
        let id = format!("minecraft:{}", gourd_data::name_of("mob_effect", e.id));
        let on = |bit: u8| e.flags & bit != 0;
        compound! {
            "id" => id, "amplifier" => e.level as i8, "duration" => e.ticks,
            "ambient" => on(1), "show_particles" => on(2), "show_icon" => on(4)
        }
    };
    n.set("active_effects", l.effects.iter().map(effect).collect::<Vec<_>>());
}

fn read_vitals(v: &mut Vitals, n: &Nbt) {
    let f = |k: &str| n.f64(k).filter(|v| v.is_finite()).map(|v| v as f32);
    let i = |k: &str| n.i64(k).map(|v| v as i32);
    // someone who left on the death screen of vanilla gets a new life
    v.health = f("Health").filter(|h| *h > 0.0).unwrap_or(v.health);
    v.food = i("foodLevel").unwrap_or(v.food);
    v.saturation = f("foodSaturationLevel").unwrap_or(v.saturation);
    v.exhaustion = f("foodExhaustionLevel").unwrap_or(v.exhaustion);
    v.xp_level = i("XpLevel").unwrap_or(v.xp_level);
    v.xp_progress = f("XpP").unwrap_or(v.xp_progress);
    v.xp_total = i("XpTotal").unwrap_or(v.xp_total);
    v.respawn = n.get("respawn").and_then(|r| {
        let dim = Dim::ALL.into_iter().find(|d| r.str("dimension").map(strip_ns) == Some(d.name()))?;
        let Nbt::IntArray(pos) = r.get("pos")? else { return None };
        let [x, y, z] = pos[..].try_into().ok()?;
        Some(RespawnPoint { dim, pos: (x, y, z), forced: r.i64("forced") == Some(1) })
    });
}
fn write_vitals(v: &Vitals, n: &mut Nbt) {
    n.set("Health", v.health);
    n.set("foodLevel", v.food);
    n.set("foodSaturationLevel", v.saturation);
    n.set("foodExhaustionLevel", v.exhaustion);
    n.set("XpLevel", v.xp_level);
    n.set("XpP", v.xp_progress);
    n.set("XpTotal", v.xp_total);
    if let Some(r) = v.respawn {
        let (x, y, z) = r.pos;
        let dim = format!("minecraft:{}", r.dim.name());
        let mut to = compound! { "dimension" => dim, "pos" => vec![x, y, z], "yaw" => 0f32, "pitch" => 0f32, "forced" => r.forced };
        if let Some(old) = n.get("respawn").filter(|o| ["dimension", "pos"].iter().all(|k| o.get(k) == to.get(k))) {
            let (yaw, pitch) = (old.get("yaw").cloned(), old.get("pitch").cloned());
            [("yaw", yaw), ("pitch", pitch)].into_iter().filter_map(|(k, v)| Some((k, v?))).for_each(|(k, v)| to.set(k, v));
        }
        n.set("respawn", to);
    } else {
        n.remove("respawn");
    }
}

/// Vanilla numbers the hotbar 0-8 and the main part 9-35.
fn read_inventory(n: &Nbt) -> Inventory {
    let mut inv = Inventory::default();
    for i in n.get("Inventory").map_or(&[][..], Nbt::as_list) {
        match i.i64("Slot") {
            Some(s @ 0..9) => inv.slots[s as usize + 36] = ItemStack::from_nbt(i),
            Some(s @ 9..36) => inv.slots[s as usize] = ItemStack::from_nbt(i),
            _ => {}
        }
    }
    for (name, slot) in EQUIPMENT {
        if let Some(i) = n.get("equipment").and_then(|e| e.get(name)) {
            inv.slots[slot] = ItemStack::from_nbt(i);
        }
    }
    inv.selected = n.i64("SelectedItemSlot").unwrap_or(0).clamp(0, 8) as usize;
    inv
}
fn write_inventory(inv: &Inventory, n: &mut Nbt) {
    // what is held by the cursor or lies in the crafting grid would go back when the window closes
    let mut inv = inv.clone();
    for i in 1..5 {
        let item = std::mem::take(&mut inv.slots[i]);
        inv.add(item);
    }
    let cursor = std::mem::take(&mut inv.cursor);
    inv.add(cursor);
    let main = (9..45).filter(|s| !inv.slots[*s].is_empty()).map(|s| {
        let mut i = inv.slots[s].to_nbt();
        i.set("Slot", if s >= 36 { s - 36 } else { s } as i8);
        i
    });
    n.set("Inventory", main.collect::<Vec<_>>());
    let worn = EQUIPMENT.iter().filter(|e| !inv.slots[e.1].is_empty());
    n.set("equipment", Nbt::Compound(worn.map(|(name, s)| (name.to_string(), inv.slots[*s].to_nbt())).collect()));
    n.set("SelectedItemSlot", inv.selected as i32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gourd_data::item;

    #[test]
    fn inventory_round_trip() {
        let mut inv = Inventory { selected: 3, ..Default::default() };
        for (i, s) in inv.slots.iter_mut().enumerate().skip(5).filter(|(i, _)| i % 3 != 0) {
            *s = ItemStack::new(item::DIAMOND, i as i32);
        }
        let mut n = Nbt::Compound(vec![]);
        write_inventory(&inv, &mut n);
        let back = read_inventory(&n);
        assert_eq!((back.slots, back.selected), (inv.slots.clone(), 3));
        let mut ender = vec![ItemStack::EMPTY; 27];
        (ender[0], ender[26]) = (ItemStack::new(item::APPLE, 3), ItemStack::new(item::STICK, 9));
        let mut read = vec![ItemStack::EMPTY; 27];
        read_slots(Some(&Nbt::List(write_slots(&ender))), &mut read);
        assert_eq!(read, ender);
        // items on the cursor are not lost
        inv.cursor = ItemStack::new(item::STICK, 2);
        write_inventory(&inv, &mut n);
        assert!(read_inventory(&n).slots.contains(&inv.cursor));
    }

    #[test]
    fn effects_keep_their_looks() {
        let effect = |flags: [bool; 3]| {
            compound! {
                "id" => "minecraft:speed", "amplifier" => 1i8, "duration" => -1,
                "ambient" => flags[0], "show_particles" => flags[1], "show_icon" => flags[2]
            }
        };
        let list = vec![effect([true, false, true]), effect([false, true, false])];
        let n = compound! { "active_effects" => list.clone(), "Air" => 6000i16 };
        let (mut l, mut back) = (Living::default(), n.clone());
        read_living(&mut l, &n);
        write_living(&l, &mut back);
        assert_eq!(back.get("active_effects").unwrap().as_list(), list);
        assert_eq!(back.i64("Air"), Some(6000));
    }
}
