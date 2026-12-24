//! Villagers as merchants: professions, offers from the official trade data, and the trading window.
use super::Act;
use crate::entity::EntityId;
use crate::inventory::HOTBAR;
use crate::server::Server;
use anyhow::Result;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{ENCHANTMENTS, State, TRADES, block_of, component, entity as e, id_of, in_tag, name_of, sound, strip_ns, tag};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader, Text, compound};
use rand::{random_range, seq::IteratorRandom};
use serde_json::Value;

/// Unemployed.
pub const NONE: u16 = 0;
/// Experience needed to reach each level.
const LEVELS: [i32; 5] = [0, 10, 70, 150, 250];
/// Container id of the trading window, outside the range used by blocks.
pub const WINDOW: i32 = 120;

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub wants: ItemStack,
    pub also: ItemStack,
    pub gives: ItemStack,
    pub uses: i32,
    pub max_uses: i32,
    pub xp: i32,
    /// How strongly reputation and demand change the price.
    pub factor: f32,
    /// As it was stored, with things we don't use.
    pub stored: Option<Nbt>,
}
#[derive(Clone, Debug)]
pub struct Villager {
    /// `villager_type` id: which biome its clothes come from.
    pub home: u16,
    /// `villager_profession` id.
    pub profession: u16,
    pub level: i32,
    pub xp: i32,
    pub offers: Vec<Offer>,
}
/// An open trading window.
#[derive(Clone, Debug)]
pub struct Session {
    pub merchant: EntityId,
    input: [ItemStack; 2],
    selected: usize,
}

impl Villager {
    pub fn new(biome: u16) -> Self {
        let b = name_of("worldgen/biome", biome);
        let home = match b {
            "desert" => "desert",
            _ if b.contains("badlands") => "desert",
            _ if b.contains("jungle") => "jungle",
            _ if b.contains("savanna") => "savanna",
            _ if b.contains("swamp") => "swamp",
            _ if b.contains("snowy") || b.contains("frozen") || b == "ice_spikes" => "snow",
            _ if b.contains("taiga") || b.contains("windswept") => "taiga",
            _ => "plains",
        };
        Self { home: id_of("villager_type", home).unwrap_or(0), profession: NONE, level: 1, xp: 0, offers: vec![] }
    }
    /// Wandering traders sell a bit of everything.
    pub fn wandering() -> Self {
        let mut v = Self::new(0);
        (0..3).for_each(|i| v.stock("wandering_trader", i));
        v
    }
    fn stock(&mut self, who: &str, level: usize) {
        let list = &TRADES[who][level];
        let home = name_of("villager_type", self.home);
        let fits = |t: &&Value| {
            let homes = &t["merchant_predicate"]["predicate"]["minecraft:predicates"]["minecraft:villager/variant"];
            homes.is_null()
                || homes.as_str().into_iter().chain(homes.as_array().into_iter().flatten().filter_map(Value::as_str)).any(|h| strip_ns(h) == home)
        };
        let n = list[0].as_u64().unwrap_or(2) as usize;
        let mut pool: Vec<&Value> = list[1].as_array().into_iter().flatten().filter(fits).collect();
        let mut got = 0;
        while got < n && !pool.is_empty() {
            if let Some(o) = offer(pool.swap_remove(random_range(0..pool.len()))) {
                self.offers.push(o);
                got += 1;
            }
        }
    }
    /// Makes sure there are offers for every level reached.
    fn restock(&mut self) {
        if self.profession != NONE && self.offers.is_empty() {
            (0..self.level as usize).for_each(|l| self.stock(name_of("villager_profession", self.profession), l));
        }
    }
}

/// Profession that works at a block.
pub fn profession_of(s: State) -> Option<u16> {
    let p = match block_of(s).name {
        "blast_furnace" => "armorer",
        "smoker" => "butcher",
        "cartography_table" => "cartographer",
        "brewing_stand" => "cleric",
        "composter" => "farmer",
        "barrel" => "fisherman",
        "fletching_table" => "fletcher",
        "cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron" => "leatherworker",
        "lectern" => "librarian",
        "stonecutter" => "mason",
        "loom" => "shepherd",
        "smithing_table" => "toolsmith",
        "grindstone" => "weaponsmith",
        _ => return None,
    };
    id_of("villager_profession", p)
}

fn stack(v: &Value) -> Option<ItemStack> {
    let n = v["count"].as_i64().unwrap_or(1) as i32;
    let id = id_of("item", v["id"].as_str()?)?;
    let mut s = ItemStack::from_nbt(&compound! { "id" => v["id"].as_str()?, "count" => n.max(1), "components" => Nbt::from_json(&v["components"]) });
    if s.is_empty() {
        s = ItemStack::new(id, n.max(1));
    }
    Some(s)
}
/// Rolls one trade. Explorer maps are drawn when the goods are shown.
fn offer(t: &Value) -> Option<Offer> {
    let mut gives = stack(&t["gives"])?;
    let mut price = t["wants"]["count"].as_i64().unwrap_or(1) as i32;
    let steps = &t["given_item_modifier"];
    for m in steps.as_array().into_iter().flatten().chain(steps.is_object().then_some(steps)) {
        match strip_ns(m["type"].as_str()?) {
            "enchant_randomly" => {
                let id = *tag("enchantment", "tradeable").iter().choose(&mut rand::rng())?;
                let max = ENCHANTMENTS[name_of("enchantment", id)]["max_level"].as_i64().unwrap_or(1) as i32;
                let level = random_range(1..=max);
                gives.set_component(component::STORED_ENCHANTMENTS, Packet::raw().varint(1).varint(id as i32).varint(level));
                let extra = 2 + random_range(0..5 + level * 10) + 3 * level;
                price += extra * if in_tag("enchantment", "double_trade_price", id) { 2 } else { 1 };
            }
            "enchant_with_levels" => {
                let power = random_range(5..20);
                let suits = |id: &&u16| {
                    let on = &ENCHANTMENTS[name_of("enchantment", **id)]["supported_items"];
                    on.as_str().is_some_and(|s| s.strip_prefix('#').map_or(strip_ns(s) == gives.name(), |t| in_tag("item", strip_ns(t), gives.id)))
                };
                let id = *tag("enchantment", "on_traded_equipment").iter().filter(suits).choose(&mut rand::rng())?;
                let max = ENCHANTMENTS[name_of("enchantment", id)]["max_level"].as_i64().unwrap_or(1) as i32;
                let level = (power * max / 20 + 1).min(max);
                gives.set_component(component::ENCHANTMENTS, Packet::raw().varint(1).varint(id as i32).varint(level));
                price += power;
            }
            "set_random_dyes" => gives.set_component(component::DYED_COLOR, Packet::raw().i32(random_range(0..0x1000000))),
            "set_random_potion" | "set_potion" => {
                let id = match m["id"].as_str().or(m["potion"].as_str()) {
                    Some(p) => id_of("potion", p)?,
                    None => *tag("potion", "tradeable").iter().choose(&mut rand::rng())?,
                };
                // potion, no custom colour, no extra effects, no name
                gives.set_component(component::POTION_CONTENTS, Packet::raw().bool(true).varint(id as i32).bool(false).varint(0).bool(false));
            }
            "exploration_map" => crate::maps::mark_explorer(&mut gives, m),
            _ => {}
        }
    }
    let mut wants = stack(&t["wants"])?;
    wants.count = price.clamp(1, wants.max_stack());
    Some(Offer {
        wants,
        also: stack(&t["additional_wants"]).unwrap_or(ItemStack::EMPTY),
        gives,
        uses: 0,
        max_uses: t["max_uses"].as_i64().unwrap_or(4) as i32,
        xp: t["xp"].as_i64().unwrap_or(1) as i32,
        factor: t["reputation_discount"].as_f64().unwrap_or(0.0) as f32,
        stored: None,
    })
}

impl Offer {
    /// Is this enough payment? Damage and names don't matter to them, only the item.
    fn paid(&self, input: &[ItemStack; 2]) -> bool {
        let enough = |have: &ItemStack, want: &ItemStack| want.is_empty() && have.is_empty() || have.id == want.id && have.count >= want.count;
        self.uses < self.max_uses && enough(&input[0], &self.wants) && enough(&input[1], &self.also)
    }
    pub fn to_nbt(&self) -> Nbt {
        let mut n = self.stored.clone().unwrap_or(compound! { "rewardExp" => true, "demand" => 0, "specialPrice" => 0 });
        n.set("buy", self.wants.to_nbt());
        n.set("sell", self.gives.to_nbt());
        if !self.also.is_empty() {
            n.set("buyB", self.also.to_nbt());
        }
        for (key, v) in [("uses", self.uses), ("maxUses", self.max_uses), ("xp", self.xp)] {
            n.set(key, v);
        }
        n.set("priceMultiplier", self.factor);
        n
    }
    pub fn from_nbt(n: &Nbt) -> Option<Self> {
        Some(Self {
            wants: ItemStack::from_nbt(n.get("buy")?),
            also: n.get("buyB").map_or(ItemStack::EMPTY, ItemStack::from_nbt),
            gives: ItemStack::from_nbt(n.get("sell")?),
            uses: n.i64("uses").unwrap_or(0) as i32,
            max_uses: n.i64("maxUses").unwrap_or(4) as i32,
            xp: n.i64("xp").unwrap_or(1) as i32,
            factor: n.f64("priceMultiplier").unwrap_or(0.0) as f32,
            stored: Some(n.clone()),
        })
    }
}

/// Opens the trading window. False if this one has nothing to sell.
pub fn open(s: &mut Server, player: EntityId, merchant: EntityId) -> bool {
    let busy = s.players.values().any(|p| p.trade.as_ref().is_some_and(|t| t.merchant == merchant) && p.body.id != player);
    if let Some(v) = s.mob_mut(merchant).and_then(|m| m.villager.as_mut()) {
        v.restock();
    }
    draw_maps(s, merchant);
    let Some(entity) = s.entity_mut(merchant) else { return false };
    let kind = entity.body.kind;
    let Some(m) = entity.mob_mut() else { return false };
    let baby = m.baby();
    let Some(v) = &mut m.villager else { return false };
    if baby || v.offers.is_empty() || busy {
        if kind == e::VILLAGER {
            super::acts::run(s, vec![(merchant, Act::Sound(sound::ENTITY_VILLAGER_NO, 1.0))]);
        }
        return false;
    }
    let title = match (&m.name, kind) {
        (Some(n), _) => n.clone(),
        (_, e::VILLAGER) => Text::translate(&format!("entity.minecraft.villager.{}", name_of("villager_profession", v.profession)), []),
        _ => Text::translate("entity.minecraft.wandering_trader", []),
    };
    crate::containers::close(s, player);
    let Some(p) = s.players.get_mut(&player) else { return false };
    p.trade = Some(Session { merchant, input: Default::default(), selected: 0 });
    p.send(Packet::new(s2c::OPEN_SCREEN).varint(WINDOW).varint(gourd_data::menu::MERCHANT as i32).text(&title));
    send_offers(s, player);
    send_window(s, player);
    true
}

/// Finds what the maps on offer lead to, and drops those that lead nowhere.
fn draw_maps(s: &mut Server, merchant: EntityId) {
    let Some((dim, at)) = s.body(merchant).map(|b| (b.dim, b.block_pos())) else { return };
    let offers = |s: &mut Server| s.mob_mut(merchant).and_then(|m| m.villager.as_mut()).map(|v| std::mem::take(&mut v.offers));
    let Some(mut list) = offers(s) else { return };
    list.retain_mut(|o| {
        let mut goods = vec![std::mem::replace(&mut o.gives, ItemStack::EMPTY)];
        crate::maps::explore(s, dim, at, &mut goods);
        o.gives = goods.pop().unwrap_or(ItemStack::EMPTY);
        !o.gives.is_empty()
    });
    if let Some(v) = s.mob_mut(merchant).and_then(|m| m.villager.as_mut()) {
        v.offers = list;
    }
}

fn cost(p: Packet, i: &ItemStack) -> Packet {
    // without component conditions
    p.varint(i.id as i32).varint(i.count).varint(0)
}
fn send_offers(s: &Server, player: EntityId) {
    let Some(p) = s.players.get(&player) else { return };
    let Some(t) = &p.trade else { return };
    let Some(v) = s.mob(t.merchant).and_then(|m| m.villager.as_ref()) else { return };
    let k = Packet::new(s2c::MERCHANT_OFFERS).varint(WINDOW).list(v.offers.iter(), |k, o| {
        let k = cost(k, &o.wants).item(&o.gives);
        k.option((!o.also.is_empty()).then_some(&o.also), cost)
            .bool(o.uses >= o.max_uses)
            .i32(o.uses)
            .i32(o.max_uses)
            .i32(o.xp)
            .i32(0)
            .f32(o.factor)
            .i32(0)
    });
    let villager = s.body(t.merchant).is_some_and(|b| b.kind == e::VILLAGER);
    p.send(k.varint(v.level).varint(v.xp).bool(villager).bool(villager));
}
/// The offer being paid for: the selected one, or else any that fits.
fn matching(s: &Server, t: &Session) -> Option<(usize, Offer)> {
    let offers = &s.mob(t.merchant)?.villager.as_ref()?.offers;
    let i = std::iter::once(t.selected).chain(0..offers.len()).find(|i| offers.get(*i).is_some_and(|o| o.paid(&t.input)))?;
    Some((i, offers[i].clone()))
}
fn send_window(s: &Server, player: EntityId) {
    let Some(p) = s.players.get(&player) else { return };
    let Some(t) = &p.trade else { return };
    let result = matching(s, t).map_or(ItemStack::EMPTY, |o| o.1.gives);
    let slots = t.input.iter().chain([&result]).chain(&p.inventory.slots[9..HOTBAR + 9]);
    let slots: Vec<&ItemStack> = slots.collect();
    p.send(Packet::new(s2c::CONTAINER_SET_CONTENT).varint(WINDOW).varint(0).list(slots.into_iter(), |k, i| k.item(i)).item(&p.inventory.cursor));
}

/// The player picked an offer from the list: move the payment into place.
pub fn select(s: &mut Server, player: EntityId, index: i32) {
    let Some(p) = s.players.get(&player) else { return };
    let Some(t) = &p.trade else { return };
    let merchant = t.merchant;
    let Some(o) = s.mob(merchant).and_then(|m| m.villager.as_ref()?.offers.get(index as usize).cloned()) else { return };
    return_input(s, player);
    let Some(p) = s.players.get_mut(&player) else { return };
    let mut input: [ItemStack; 2] = Default::default();
    for (want, to) in [&o.wants, &o.also].into_iter().zip(&mut input) {
        for i in &mut p.inventory.slots[9..HOTBAR + 9] {
            if !want.is_empty() && i.id == want.id && (to.is_empty() || to.stacks_with(i)) {
                let n = i.max_stack() - to.count;
                let got = i.take(n);
                let count = to.count + got.count;
                *to = ItemStack { count, ..got };
                if to.count >= to.max_stack() {
                    break;
                }
            }
        }
    }
    p.trade = Some(Session { merchant, input, selected: index as usize });
    s.held_item_changed(player);
    send_window(s, player);
}
fn return_input(s: &mut Server, player: EntityId) {
    let Some(t) = s.players.get_mut(&player).and_then(|p| p.trade.as_mut()) else { return };
    for i in std::mem::take(&mut t.input) {
        if !i.is_empty() {
            s.give(player, i);
        }
    }
}
/// Ends trading; the payment on the counter goes back.
pub fn close(s: &mut Server, player: EntityId) {
    if s.players.get(&player).is_none_or(|p| p.trade.is_none()) {
        return;
    }
    return_input(s, player);
    let Some(p) = s.players.get_mut(&player) else { return };
    p.trade = None;
    let cursor = std::mem::take(&mut p.inventory.cursor);
    if !cursor.is_empty() {
        s.give(player, cursor);
    }
    s.send_inventory(player);
}

/// Takes the result once, paying for it.
fn buy(s: &mut Server, player: EntityId) -> Option<ItemStack> {
    let t = s.players.get(&player)?.trade.clone()?;
    let (i, o) = matching(s, &t)?;
    let t = s.players.get_mut(&player)?.trade.as_mut()?;
    t.input[0].take(o.wants.count);
    t.input[1].take(o.also.count);
    let merchant = t.merchant;
    let v = s.mob_mut(merchant)?.villager.as_mut()?;
    v.offers[i].uses += 1;
    v.xp += o.xp;
    let mut levelled = false;
    if v.profession != NONE && v.level < 5 && v.xp >= LEVELS[v.level as usize] {
        v.stock(name_of("villager_profession", v.profession), v.level as usize);
        v.level += 1;
        levelled = true;
    }
    let (dim, pos) = s.body(merchant).map(|b| (b.dim, b.pos))?;
    super::drop_xp(s, dim, pos, random_range(3..=6) + if levelled { 5 } else { 0 });
    let mut acts = vec![(merchant, Act::Sound(sound::ENTITY_VILLAGER_YES, 1.0))];
    if levelled {
        s.mob_mut(merchant)?.changed = true;
        acts.push((merchant, Act::Event(14)));
    }
    draw_maps(s, merchant);
    super::acts::run(s, acts);
    crate::progress::count(s, player, "traded_with_villager", 1);
    crate::progress::made(s, player, None, &o.gives, &[]);
    let f = crate::progress::Facts { item: Some(&o.gives), entity: Some(merchant), ..Default::default() };
    crate::progress::trigger(s, player, "villager_trade", f);
    send_offers(s, player);
    Some(o.gives)
}

/// Clicks in the trading window. Slots: 0 and 1 payment, 2 result, 3-29 main inventory, 30-38 hotbar.
pub fn click(s: &mut Server, player: EntityId, r: &mut Reader) -> Result<()> {
    let (_window, _state, slot, button, mode) = (r.varint()?, r.varint()?, r.i16()?, r.u8()?, r.varint()?);
    let slot = slot as i32;
    match (slot, mode) {
        // take the result, or all of it with shift
        (2, 0 | 1) => loop {
            let Some(p) = s.players.get(&player) else { break };
            let Some(gives) = p.trade.as_ref().and_then(|t| matching(s, t)).map(|o| o.1.gives) else { break };
            let cursor = &p.inventory.cursor;
            if mode == 0 && !cursor.is_empty() && !(cursor.stacks_with(&gives) && cursor.count + gives.count <= gives.max_stack()) {
                break;
            }
            let Some(got) = buy(s, player) else { break };
            if mode == 1 {
                s.give(player, got);
                continue;
            }
            let c = &mut s.players.get_mut(&player).expect("just looked up").inventory.cursor;
            *c = ItemStack { count: c.count + got.count, ..got };
            break;
        },
        (0..=38, 0 | 1) => {
            let Some(p) = s.players.get_mut(&player) else { return Ok(()) };
            let Some(t) = p.trade.as_mut() else { return Ok(()) };
            let (cursor, own) = (&mut p.inventory.cursor, slot < 2);
            if mode == 1 {
                let from = if own { &mut t.input[slot as usize] } else { &mut p.inventory.slots[slot as usize + 6] };
                let mut moved = std::mem::take(from);
                if own {
                    s.give(player, moved);
                } else {
                    for i in &mut t.input {
                        if i.is_empty() || i.stacks_with(&moved) {
                            let part = moved.take(moved.max_stack() - i.count);
                            *i = if part.is_empty() { std::mem::take(i) } else { ItemStack { count: i.count + part.count, ..part } };
                        }
                    }
                    p.inventory.slots[slot as usize + 6] = moved;
                }
            } else {
                let at = if own { &mut t.input[slot as usize] } else { &mut p.inventory.slots[slot as usize + 6] };
                pick(cursor, at, button == 1);
            }
        }
        // dropping outside the window
        (-999, 0) => {
            let Some(p) = s.players.get_mut(&player) else { return Ok(()) };
            let item = p.inventory.cursor.take(if button == 1 { 1 } else { i32::MAX });
            if !item.is_empty() {
                s.throw_item(player, item);
            }
        }
        _ => {}
    }
    s.held_item_changed(player);
    send_window(s, player);
    Ok(())
}
/// A plain click with the cursor on a slot.
fn pick(cursor: &mut ItemStack, at: &mut ItemStack, right: bool) {
    if cursor.is_empty() {
        let n = if right { (at.count + 1) / 2 } else { at.count };
        *cursor = at.take(n);
    } else if at.is_empty() || at.stacks_with(cursor) {
        let n = if right { 1 } else { cursor.count };
        let part = cursor.take(n.min(cursor.max_stack() - at.count));
        if !part.is_empty() {
            *at = ItemStack { count: at.count + part.count, ..part };
        }
    } else {
        std::mem::swap(cursor, at);
    }
}

/// Merchants stand still while trading, windows close when they are gone, and goods come back twice a day.
pub fn tick(s: &mut Server) {
    let gone: Vec<EntityId> = s
        .players
        .values()
        .filter_map(|p| {
            let t = p.trade.as_ref()?;
            let near = s.entity(t.merchant).is_some_and(|m| {
                m.body.dim == p.body.dim && crate::entity::distance(m.body.pos, p.body.pos) < 8.0 && m.mob().is_some_and(|m| m.alive())
            });
            (!near || p.dead).then_some(p.body.id)
        })
        .collect();
    for id in gone {
        s.players[&id].send(Packet::new(s2c::CONTAINER_CLOSE).varint(WINDOW));
        close(s, id);
    }
    if s.day_time % 24000 == 2000 || s.day_time % 24000 == 8000 {
        for e in s.worlds.iter_mut().flat_map(|w| w.entities.values_mut()) {
            if e.body.kind == e::VILLAGER
                && let Some(v) = e.mob_mut().and_then(|m| m.villager.as_mut())
            {
                v.offers.iter_mut().for_each(|o| o.uses = 0);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profession_has_offers() {
        for p in gourd_data::registry("villager_profession").iter().filter(|p| !matches!(**p, "none" | "nitwit")) {
            let mut v = Villager::new(gourd_data::biome::PLAINS);
            v.profession = id_of("villager_profession", p).unwrap();
            v.level = 5;
            v.restock();
            assert!(v.offers.len() >= 7, "{p}: {}", v.offers.len());
            for o in &v.offers {
                assert!(!o.wants.is_empty() && !o.gives.is_empty(), "{p}: {o:?}");
                let back = Offer::from_nbt(&o.to_nbt()).unwrap();
                assert_eq!(&Offer { stored: None, ..back }, o);
            }
        }
        // what only vanilla uses stays
        let o = Villager::wandering().offers.remove(0).to_nbt();
        let mut changed = o.clone();
        changed.set("demand", 7);
        assert_eq!((o.i64("demand"), Offer::from_nbt(&changed).unwrap().to_nbt()), (Some(0), changed));
        assert!(Villager::wandering().offers.len() >= 5);
    }
}
