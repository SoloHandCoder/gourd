//! Villagers as merchants: professions, offers from the official trade data, and the trading window.
use super::Act;
use crate::containers;
use crate::entity::EntityId;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{ENCHANTMENTS, State, TRADES, block_of, component, entity as e, id_of, in_tag, name_of, sound, strip_ns, tag};
use gourd_protocol::{ItemStack, Nbt, Packet, Text, compound};
use rand::{random_range, seq::IteratorRandom};
use serde_json::Value;

/// Unemployed.
pub const NONE: u16 = 0;
/// Experience needed to reach each level.
const LEVELS: [i32; 5] = [0, 10, 70, 150, 250];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub wants: ItemStack,
    pub also: ItemStack,
    pub gives: ItemStack,
    pub uses: i32,
    pub max_uses: i32,
    pub xp: i32,
    /// How strongly reputation and demand change the price.
    pub factor: f32,
    /// Rises while it sells out, and with it the price.
    pub demand: i32,
    /// Added to the price for the player who looks at it.
    pub special: i32,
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
    /// `Server::game_time` when goods last came back.
    pub restocked: u64,
    pub life: super::village::Life,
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
        Self {
            home: id_of("villager_type", home).unwrap_or(0),
            profession: NONE,
            level: 1,
            xp: 0,
            offers: vec![],
            restocked: 0,
            life: Default::default(),
        }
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
        ..Offer::default()
    })
}

impl Offer {
    /// What it costs right now, of the first item.
    pub fn price(&self) -> i32 {
        let more = (self.wants.count as f32 * self.demand as f32 * self.factor).floor().max(0.0) as i32;
        (self.wants.count.saturating_add(more).saturating_add(self.special)).clamp(1, self.wants.max_stack().max(1))
    }
    /// New goods: what sold well gets more expensive, the rest cheaper.
    pub fn settle(&mut self) {
        self.demand = self.demand.saturating_add(2 * self.uses - self.max_uses);
        self.uses = 0;
    }
    /// Is this enough payment? Damage and names don't matter to them, only the item.
    pub fn paid(&self, a: &ItemStack, b: &ItemStack) -> bool {
        let enough = |have: &ItemStack, want: &ItemStack| want.is_empty() && have.is_empty() || have.id == want.id && have.count >= want.count;
        self.uses < self.max_uses && enough(a, &self.wants) && enough(b, &self.also)
    }
    pub fn to_nbt(&self) -> Nbt {
        let mut n = self.stored.clone().unwrap_or(compound! { "rewardExp" => true });
        n.set("buy", self.wants.to_nbt());
        n.set("sell", self.gives.to_nbt());
        if !self.also.is_empty() {
            n.set("buyB", self.also.to_nbt());
        }
        for (key, v) in [("uses", self.uses), ("maxUses", self.max_uses), ("xp", self.xp), ("demand", self.demand), ("specialPrice", self.special)] {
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
            demand: n.i64("demand").unwrap_or(0) as i32,
            special: n.i64("specialPrice").unwrap_or(0) as i32,
            stored: Some(n.clone()),
        })
    }
}

/// Opens the trading window. False if this one has nothing to sell.
pub fn open(s: &mut Server, player: EntityId, merchant: EntityId) -> bool {
    let busy = s.players.values().any(|p| containers::merchant(p).is_some_and(|m| m.0 == merchant) && p.body.id != player);
    if let Some(v) = s.mob_mut(merchant).and_then(|m| m.villager.as_mut()) {
        v.restock();
    }
    draw_maps(s, merchant);
    if !busy {
        haggle(s, player, merchant);
    }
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
    if let Some(window) = containers::open_merchant(s, player, merchant, &title) {
        send_offers(s, player, merchant, window);
    }
    true
}

/// Prices for a player: friends pay less, and so do heroes.
fn haggle(s: &mut Server, player: EntityId, merchant: EntityId) {
    let Some(p) = s.players.get(&player) else { return };
    let (uuid, hero) = (p.profile.uuid, crate::effects::level(&p.body, gourd_data::effect::HERO_OF_THE_VILLAGE));
    let Some(v) = s.mob_mut(merchant).and_then(|m| m.villager.as_mut()) else { return };
    let opinion = v.life.opinion(uuid);
    for o in &mut v.offers {
        o.special = -((opinion as f32 * o.factor).floor() as i32);
        if let Some(level) = hero {
            o.special -= (((0.3 + 0.0625 * level as f64) * o.wants.count as f64) as i32).max(1);
        }
    }
}
/// The offers as someone sees them who has to pay for them.
pub fn priced(offers: &[Offer]) -> Vec<Offer> {
    let real = |o: &Offer| Offer { wants: ItemStack { count: o.price(), ..o.wants.clone() }, ..o.clone() };
    offers.iter().map(real).collect()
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
fn send_offers(s: &Server, player: EntityId, merchant: EntityId, window: i32) {
    let Some(p) = s.players.get(&player) else { return };
    let Some(v) = s.mob(merchant).and_then(|m| m.villager.as_ref()) else { return };
    let k = Packet::new(s2c::MERCHANT_OFFERS).varint(window).list(v.offers.iter(), |k, o| {
        let k = cost(k, &o.wants).item(&o.gives);
        k.option((!o.also.is_empty()).then_some(&o.also), cost)
            .bool(o.uses >= o.max_uses)
            .i32(o.uses)
            .i32(o.max_uses)
            .i32(o.xp)
            .i32(o.special)
            .f32(o.factor)
            .i32(o.demand)
    });
    let villager = s.body(merchant).is_some_and(|b| b.kind == e::VILLAGER);
    p.send(k.varint(v.level).varint(v.xp).bool(villager).bool(villager));
}
/// What a merchant does after one of the offers was taken and paid for.
pub fn sold(s: &mut Server, player: EntityId, merchant: EntityId, i: usize) {
    let Some(v) = s.mob_mut(merchant).and_then(|m| m.villager.as_mut()) else { return };
    let Some(o) = v.offers.get_mut(i) else { return };
    o.uses += 1;
    let (gives, xp) = (o.gives.clone(), o.xp);
    v.xp += xp;
    let mut levelled = false;
    if v.profession != NONE && v.level < 5 && v.xp >= LEVELS[v.level as usize] {
        v.stock(name_of("villager_profession", v.profession), v.level as usize);
        v.level += 1;
        levelled = true;
    }
    let Some((dim, pos)) = s.body(merchant).map(|b| (b.dim, b.pos)) else { return };
    super::drop_xp(s, dim, pos, random_range(3..=6) + if levelled { 5 } else { 0 });
    let mut acts = vec![(merchant, Act::Sound(sound::ENTITY_VILLAGER_YES, 1.0))];
    if levelled {
        if let Some(m) = s.mob_mut(merchant) {
            m.changed = true;
        }
        acts.push((merchant, Act::Event(14)));
        draw_maps(s, merchant);
        crate::survival::add_effect(s, merchant, gourd_data::effect::REGENERATION, 0, 200);
    }
    super::acts::run(s, acts);
    if let Some(uuid) = s.players.get(&player).map(|p| p.profile.uuid) {
        super::village::remember(s, merchant, uuid, super::village::Deed::Traded);
        haggle(s, player, merchant);
    }
    crate::progress::count(s, player, "traded_with_villager", 1);
    crate::progress::made(s, player, None, &gives, &[]);
    let f = crate::progress::Facts { item: Some(&gives), entity: Some(merchant), ..Default::default() };
    crate::progress::trigger(s, player, "villager_trade", f);
    if let Some((_, window)) = s.players.get(&player).and_then(containers::merchant) {
        send_offers(s, player, merchant, window);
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
