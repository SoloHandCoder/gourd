//! What each kind of mob is like: goals, targets, food, sounds. Numbers follow vanilla.
use gourd_data::{Entity, effect, entity as e, entity_types, id_of};
use std::sync::LazyLock;

/// Kinds of mobs, as `gourd_data::entity` ids.
pub type Kinds = &'static [u16];

/// Things to do with the legs, highest priority first. `f64`s are speed factors unless noted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    /// Pets that were told to sit.
    Sit,
    /// Run around after being hurt or while burning.
    Panic(f64),
    /// Keep a distance in blocks from these mobs.
    Avoid(Kinds, f64, f64),
    AvoidPlayers(f64, f64),
    /// Undead looking for shade.
    FleeSun(f64),
    /// Creeper fuse.
    Swell,
    /// Endermen stand still while being looked at.
    Freeze,
    Leap(f64),
    Melee(f64),
    Shoot {
        shot: Shot,
        speed: f64,
        /// Ticks between shots, for normal difficulty.
        every: u32,
        range: f64,
    },
    /// Guardian beam.
    Beam,
    /// Evoker fangs and vexes.
    Cast,
    Breed(f64),
    /// Villagers walk to their work station.
    Work(f64),
    /// And don't stray too far from their village; at night they stay close to their bed.
    Home(f64),
    /// Pillagers march across the land.
    Patrol(f64),
    Tempt(f64),
    FollowParent(f64),
    /// Pets: speed, distance to start and to stop.
    FollowOwner(f64, f64, f64),
    /// Untamed horses running with a rider.
    Buck(f64),
    /// Sheep eating grass.
    Graze,
    /// Land animals and fish that want back into water.
    ToWater(f64),
    /// Walk somewhere, on average every this many ticks.
    Wander(f64, u32),
    Swim(f64),
    /// Fly to random points around.
    Flutter(f64),
    /// Ghasts.
    Drift,
    /// Slimes.
    Hop,
    /// Phantoms.
    Swoop,
    /// Vexes.
    Charge,
}

/// What ranged attackers use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot {
    Bow,
    Crossbow,
    Trident,
    Potion,
    Fireballs,
    Ghast,
    Snowball,
    IceBall,
    Spit,
    Skull,
    Bullet,
    Wind,
}

/// Whom to attack, most important first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Whoever hurt it; with `true` others of its kind join.
    Revenge(bool),
    Players,
    /// Only while angry.
    AngryPlayers,
    /// Spiders by day leave players alone.
    PlayersInDark,
    /// Endermen.
    Starers,
    Any(Kinds),
    /// Prey of untamed animals.
    Prey(Kinds),
    /// Tame wolves help their owner.
    OwnerFights,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Walk,
    /// Swims, flops around on land.
    Swim,
    /// Swims and walks.
    Amphibious,
    /// No gravity, moves in straight lines.
    Fly,
    Hop,
    Still,
}

#[derive(Debug)]
pub struct Def {
    pub goals: Vec<Goal>,
    pub targets: Vec<Target>,
    pub motion: Motion,
    /// Item tag it can be tempted, fed and bred with.
    pub food: Option<&'static str>,
    pub tame_with: Option<&'static str>,
    pub xp: u32,
    /// Effect given by its melee hits: (id, level, ticks).
    pub hit_effect: Option<(u16, i32, i32)>,
    pub burns: bool,
    pub breathes_water: bool,
    pub hostile: bool,
    /// Never despawns when far away.
    pub keeps: bool,
    pub climbs: bool,
    pub doors: bool,
    pub no_fall_damage: bool,
    pub ambient: Option<u16>,
    pub hurt: Option<u16>,
    pub death: Option<u16>,
}

pub const VILLAGERS: Kinds = &[e::VILLAGER, e::WANDERING_TRADER];
const GOLEM: Kinds = &[e::IRON_GOLEM];
const ZOMBIE_PREY: Kinds = &[e::VILLAGER, e::WANDERING_TRADER, e::IRON_GOLEM];
const ILLAGERS: Kinds = &[e::PILLAGER, e::VINDICATOR, e::EVOKER, e::ILLUSIONER, e::RAVAGER, e::VEX, e::WITCH];
const ZOMBIES: Kinds = &[e::ZOMBIE, e::HUSK, e::DROWNED, e::ZOMBIE_VILLAGER, e::FROSTBITE, e::ZOGLIN];
const SKELETONS: Kinds = &[e::SKELETON, e::STRAY, e::BOGGED, e::PARCHED, e::WITHER_SKELETON];
const HOSTILES: Kinds = &[
    e::ZOMBIE,
    e::HUSK,
    e::DROWNED,
    e::ZOMBIE_VILLAGER,
    e::FROSTBITE,
    e::SKELETON,
    e::STRAY,
    e::BOGGED,
    e::PARCHED,
    e::WITHER_SKELETON,
    e::SPIDER,
    e::CAVE_SPIDER,
    e::WITCH,
    e::SLIME,
    e::MAGMA_CUBE,
    e::PILLAGER,
    e::VINDICATOR,
    e::EVOKER,
    e::RAVAGER,
    e::VEX,
    e::SILVERFISH,
    e::ENDERMITE,
    e::PHANTOM,
    e::BLAZE,
    e::GHAST,
    e::ZOGLIN,
];
const FISH: Kinds = &[e::COD, e::SALMON, e::TROPICAL_FISH, e::PUFFERFISH, e::TADPOLE, e::SQUID, e::GLOW_SQUID];

/// Everything a normal land animal does at walking speed; the rest comes from [`Goal`]s placed before.
fn animal(panic: f64, tempt: f64, parent: f64, wander: f64) -> Vec<Goal> {
    use Goal::*;
    vec![Panic(panic), Breed(1.0), Tempt(tempt), FollowParent(parent), Wander(wander, 120)]
}

fn define(t: &Entity) -> Def {
    use Goal::*;
    use Target::*;
    let is = |class: &str| t.supers.contains(&class);
    let monster = t.category == "monster";
    let is_animal = is("Animal");
    let tag = |name: &str| gourd_data::in_tag("entity_type", name, t.id);
    let sound_name = match t.name {
        "cave_spider" => "spider",
        "mooshroom" => "cow",
        "trader_llama" => "llama",
        "giant" => "zombie",
        "pufferfish" => "puffer_fish",
        n => n,
    };
    let sound = |what: &str| id_of("sound_event", &format!("entity.{sound_name}.{what}"));
    let mut d = Def {
        goals: vec![Wander(1.0, 120)],
        targets: vec![],
        motion: Motion::Walk,
        food: None,
        tame_with: None,
        xp: if is("Monster") {
            5
        } else if is_animal || is("WaterAnimal") || is("AgeableWaterCreature") {
            2
        } else {
            0
        },
        hit_effect: None,
        burns: tag("burn_in_daylight"),
        breathes_water: tag("can_breathe_under_water") || is("WaterAnimal") || is("AgeableWaterCreature"),
        hostile: monster,
        keeps: is_animal && !monster || is("AbstractGolem") || is("AbstractVillager"),
        climbs: is("Spider"),
        doors: is("AbstractVillager"),
        no_fall_damage: tag("fall_damage_immune"),
        ambient: sound("ambient"),
        hurt: sound("hurt"),
        death: sound("death"),
    };
    if is_animal {
        d.goals = animal(1.25, 1.1, 1.1, 1.0);
        let food = match t.name {
            "mooshroom" => "cow_food",
            "donkey" | "mule" | "skeleton_horse" => "horse_food",
            "trader_llama" => "llama_food",
            "zombie_nautilus" => "nautilus_food",
            n => &*format!("{n}_food").leak(),
        };
        d.food = (!gourd_data::tag("item", food).is_empty()).then_some(food);
    } else if monster {
        d.goals = vec![Melee(1.0), Wander(1.0, 120)];
        d.targets = vec![Revenge(false), Players];
    }
    if is("AbstractHorse") {
        d.goals.insert(0, Buck(1.2));
        d.xp = 2;
    }
    if is("AbstractFish") {
        d.motion = Motion::Swim;
        d.goals = vec![Panic(1.25), AvoidPlayers(8.0, 1.4), Swim(1.0)];
    }
    if is("AbstractSkeleton") {
        let shoot = Shoot { shot: Shot::Bow, speed: 1.0, every: if matches!(t.name, "bogged" | "parched") { 70 } else { 30 }, range: 15.0 };
        d.goals = vec![FleeSun(1.0), Avoid(&[e::WOLF], 6.0, 1.2), shoot, Wander(1.0, 120)];
        d.targets = vec![Revenge(false), Players, Any(GOLEM)];
    }
    if is("Zombie") {
        d.targets = vec![Revenge(true), Players, Any(ZOMBIE_PREY)];
    }
    match t.name {
        "cow" | "mooshroom" => d.goals = animal(2.0, 1.25, 1.25, 1.0),
        "chicken" => {
            d.goals = animal(1.4, 1.0, 1.1, 1.0);
            d.no_fall_damage = true;
        }
        "sheep" => d.goals.insert(4, Graze),
        "goat" => d.goals = animal(2.0, 1.25, 1.25, 1.0),
        "rabbit" => {
            d.goals = animal(2.2, 1.0, 1.1, 0.6);
            d.goals.splice(3..3, [AvoidPlayers(8.0, 2.2), Avoid(&[e::WOLF], 10.0, 2.2), Avoid(HOSTILES, 4.0, 2.2)]);
        }
        "panda" => {
            d.goals.insert(1, Melee(1.2));
            d.targets = vec![Revenge(true)];
        }
        "polar_bear" => {
            d.goals = vec![Melee(1.25), FollowParent(1.25), Wander(1.0, 120)];
            d.targets = vec![Revenge(true), AngryPlayers, Prey(&[e::FOX])];
        }
        "ocelot" => {
            d.goals = vec![Tempt(0.6), AvoidPlayers(16.0, 1.33), Leap(0.3), Melee(1.33), Breed(0.8), Wander(0.8, 120)];
            d.targets = vec![Prey(&[e::CHICKEN])];
        }
        "cat" => {
            d.goals = vec![
                Panic(1.5),
                Sit,
                Tempt(0.6),
                AvoidPlayers(16.0, 1.33),
                FollowOwner(1.0, 10.0, 5.0),
                Leap(0.3),
                Melee(1.33),
                Breed(0.8),
                FollowParent(1.0),
                Wander(0.8, 120),
            ];
            d.targets = vec![Prey(&[e::RABBIT])];
            d.tame_with = Some("cat_food");
        }
        "wolf" => {
            d.goals = vec![
                Sit,
                Avoid(&[e::LLAMA, e::TRADER_LLAMA], 24.0, 1.5),
                Leap(0.4),
                Melee(1.0),
                FollowOwner(1.0, 10.0, 2.0),
                Breed(1.0),
                FollowParent(1.0),
                Wander(1.0, 120),
            ];
            d.targets = vec![OwnerFights, Revenge(true), AngryPlayers, Prey(&[e::SHEEP, e::RABBIT, e::FOX]), Any(SKELETONS)];
        }
        "fox" => {
            d.goals = vec![
                Panic(2.2),
                Breed(1.0),
                Avoid(&[e::WOLF, e::POLAR_BEAR], 8.0, 1.6),
                AvoidPlayers(12.0, 1.6),
                Leap(0.4),
                Melee(1.2),
                FollowParent(1.25),
                Wander(1.0, 120),
            ];
            d.targets = vec![Prey(&[e::CHICKEN, e::RABBIT, e::COD, e::SALMON, e::TROPICAL_FISH])];
        }
        "parrot" => {
            d.goals = vec![Panic(1.25), Sit, FollowOwner(1.0, 5.0, 1.0), Flutter(1.0)];
            d.motion = Motion::Fly;
            d.tame_with = Some("parrot_food");
            d.food = None;
        }
        "bee" => {
            d.goals = vec![Melee(1.4), Breed(1.0), Tempt(1.25), FollowParent(1.25), Flutter(1.0)];
            d.targets = vec![Revenge(true), AngryPlayers];
            d.motion = Motion::Fly;
            d.hit_effect = Some((effect::POISON, 0, 200));
        }
        "turtle" => {
            d.goals = vec![Panic(1.2), Breed(1.0), Tempt(1.1), ToWater(1.0), Swim(1.0), Wander(1.0, 100)];
            d.motion = Motion::Amphibious;
            d.breathes_water = true;
        }
        "axolotl" => {
            d.goals = vec![Melee(1.0), Breed(1.0), Tempt(1.0), FollowParent(1.0), ToWater(1.0), Swim(1.0), Wander(1.0, 120)];
            d.targets = vec![Revenge(false), Any(&[e::DROWNED, e::GUARDIAN, e::ELDER_GUARDIAN]), Prey(FISH)];
            d.motion = Motion::Amphibious;
            d.breathes_water = true;
        }
        "frog" => {
            d.goals = vec![Panic(2.0), Breed(1.0), Tempt(1.25), Leap(0.4), Melee(1.25), Swim(0.8), Wander(1.0, 120)];
            d.targets = vec![Prey(&[e::SLIME, e::MAGMA_CUBE])];
            d.motion = Motion::Amphibious;
            d.no_fall_damage = true;
            d.breathes_water = true;
        }
        "llama" | "trader_llama" => {
            d.goals.insert(1, Shoot { shot: Shot::Spit, speed: 1.25, every: 40, range: 20.0 });
            d.targets = vec![Revenge(false), Prey(&[e::WOLF])];
        }
        "hoglin" => {
            d.goals = vec![Melee(1.0), Breed(0.6), FollowParent(0.6), Wander(0.4, 120)];
            d.targets = vec![Revenge(true), Players];
            d.keeps = true;
            d.xp = 5;
        }
        "strider" => d.goals = vec![Panic(1.65), Breed(1.0), Tempt(1.4), FollowParent(1.0), Wander(1.0, 60)],
        "camel" => d.goals = vec![Panic(4.0), Breed(1.0), Tempt(2.5), FollowParent(2.5), Wander(2.0, 120)],
        "camel_husk" | "zombie_horse" => {
            d.goals = vec![Tempt(1.25), Wander(0.7, 120)];
            d.keeps = false;
        }
        "nautilus" | "zombie_nautilus" => {
            d.goals = vec![Panic(1.2), Sit, Melee(1.3), FollowOwner(1.0, 10.0, 4.0), Breed(0.4), Tempt(1.3), Swim(1.0)];
            d.targets = vec![Revenge(false)];
            d.tame_with = d.food;
            d.motion = Motion::Swim;
            d.breathes_water = true;
        }
        "happy_ghast" => {
            d.goals = vec![Tempt(1.0), FollowParent(1.1), Drift];
            d.motion = Motion::Fly;
        }
        "allay" => {
            d.goals = vec![Panic(2.0), Flutter(1.0)];
            d.motion = Motion::Fly;
            d.keeps = true;
        }
        "bat" => {
            d.goals = vec![Flutter(1.0)];
            d.motion = Motion::Fly;
        }
        "squid" | "glow_squid" => {
            d.goals = vec![Panic(1.5), Swim(1.0)];
            d.motion = Motion::Swim;
        }
        "dolphin" => {
            d.goals = vec![Melee(1.2), Swim(1.0)];
            d.targets = vec![Revenge(true)];
            d.motion = Motion::Swim;
        }
        "villager" => {
            d.goals = vec![
                Panic(0.75),
                Avoid(ZOMBIES, 8.0, 0.75),
                Avoid(ILLAGERS, 12.0, 0.75),
                Breed(0.5),
                Work(0.5),
                FollowParent(0.6),
                Home(0.5),
                Wander(0.5, 100),
            ];
            d.xp = 0;
        }
        "wandering_trader" => {
            d.goals = vec![Avoid(ZOMBIES, 8.0, 0.5), Avoid(ILLAGERS, 12.0, 0.5), Panic(0.5), Wander(0.35, 120)];
            d.keeps = false;
        }
        "iron_golem" => {
            d.goals = vec![Melee(1.0), Wander(0.6, 240)];
            d.targets = vec![Revenge(false), AngryPlayers, Any(HOSTILES)];
        }
        "snow_golem" => {
            d.goals = vec![Shoot { shot: Shot::Snowball, speed: 1.25, every: 20, range: 10.0 }, Wander(1.0, 120)];
            d.targets = vec![Any(HOSTILES)];
        }
        "creeper" => {
            d.goals = vec![Swell, Avoid(&[e::CAT, e::OCELOT], 6.0, 1.2), Melee(1.0), Wander(0.8, 120)];
            d.targets = vec![Players, Revenge(false)];
        }
        "spider" | "cave_spider" => {
            d.goals = vec![Avoid(&[e::ARMADILLO], 6.0, 1.2), Leap(0.4), Melee(1.0), Wander(0.8, 120)];
            d.targets = vec![Revenge(false), PlayersInDark, Any(GOLEM)];
            if t.name == "cave_spider" {
                d.hit_effect = Some((effect::POISON, 0, 140));
            }
        }
        "husk" => d.hit_effect = Some((effect::HUNGER, 0, 140)),
        "wither_skeleton" => {
            d.goals = vec![Avoid(&[e::WOLF], 6.0, 1.2), Melee(1.2), Wander(1.0, 120)];
            d.targets.push(Any(&[e::PIGLIN, e::PIGLIN_BRUTE]));
            d.hit_effect = Some((effect::WITHER, 0, 200));
        }
        "frostbite" => {
            d.goals = vec![Shoot { shot: Shot::IceBall, speed: 1.0, every: 30, range: 16.0 }, Melee(1.0), Wander(1.0, 120)];
            d.hit_effect = id_of("mob_effect", "freezing").map(|f| (f, 0, 60));
        }
        "drowned" => {
            d.goals = vec![Shoot { shot: Shot::Trident, speed: 1.0, every: 40, range: 10.0 }, Melee(1.0), Swim(1.0), Wander(1.0, 120)];
            d.targets = vec![Revenge(true), Players, Any(ZOMBIE_PREY), Any(&[e::AXOLOTL])];
            d.motion = Motion::Amphibious;
        }
        "zombified_piglin" => d.targets = vec![Revenge(true), AngryPlayers],
        "piglin" => {
            d.goals = vec![Shoot { shot: Shot::Crossbow, speed: 1.0, every: 50, range: 8.0 }, Melee(1.0), Wander(0.6, 120)];
            d.targets = vec![Revenge(true), Players, Any(&[e::WITHER_SKELETON])];
        }
        "piglin_brute" => {
            d.xp = 20;
            d.targets = vec![Revenge(true), Players];
        }
        "enderman" => {
            d.goals = vec![Freeze, Melee(1.0), Wander(1.0, 120)];
            d.targets = vec![Starers, Revenge(false), Any(&[e::ENDERMITE])];
        }
        "slime" | "magma_cube" | "sulfur_cube" => {
            d.goals = vec![Hop];
            d.motion = Motion::Hop;
            d.targets = if t.name == "sulfur_cube" { vec![] } else { vec![Players, Any(GOLEM)] };
            d.no_fall_damage |= t.name == "magma_cube";
        }
        "witch" => {
            d.goals = vec![Shoot { shot: Shot::Potion, speed: 1.0, every: 60, range: 10.0 }, Wander(1.0, 120)];
        }
        "pillager" => {
            d.goals = vec![Shoot { shot: Shot::Crossbow, speed: 1.0, every: 45, range: 12.0 }, Patrol(0.6), Wander(0.6, 120)];
            d.targets = vec![Revenge(true), Players, Any(ZOMBIE_PREY)];
        }
        "illusioner" => {
            d.goals = vec![Shoot { shot: Shot::Bow, speed: 0.5, every: 30, range: 15.0 }, Wander(0.6, 120)];
            d.targets = vec![Revenge(true), Players, Any(ZOMBIE_PREY)];
        }
        "vindicator" => {
            d.goals = vec![Melee(1.0), Patrol(0.6), Wander(0.6, 120)];
            d.targets = vec![Revenge(true), Players, Any(ZOMBIE_PREY)];
        }
        "ravager" => {
            d.goals = vec![Melee(1.0), Wander(0.4, 120)];
            d.targets = vec![Revenge(true), Players, Any(ZOMBIE_PREY)];
            d.xp = 20;
        }
        "evoker" => {
            d.goals = vec![Cast, AvoidPlayers(8.0, 1.0), Wander(0.6, 120)];
            d.targets = vec![Revenge(true), Players, Any(ZOMBIE_PREY)];
            d.xp = 10;
        }
        "vex" => {
            d.goals = vec![Charge, Flutter(0.4)];
            d.targets = vec![Revenge(true), Players];
            d.motion = Motion::Fly;
            d.xp = 3;
        }
        "phantom" => {
            d.goals = vec![Swoop];
            d.targets = vec![Players];
            d.motion = Motion::Fly;
            d.xp = 5;
        }
        "blaze" => {
            d.goals = vec![Shoot { shot: Shot::Fireballs, speed: 1.0, every: 6, range: 48.0 }, Wander(1.0, 120)];
            d.targets = vec![Revenge(true), Players];
            d.no_fall_damage = true;
            d.xp = 10;
        }
        "ghast" => {
            d.goals = vec![Shoot { shot: Shot::Ghast, speed: 0.0, every: 60, range: 64.0 }, Drift];
            d.targets = vec![Players];
            d.motion = Motion::Fly;
        }
        "breeze" => {
            d.goals = vec![Shoot { shot: Shot::Wind, speed: 0.6, every: 45, range: 16.0 }, Wander(0.6, 120)];
            d.no_fall_damage = true;
            d.xp = 10;
        }
        "guardian" | "elder_guardian" => {
            d.goals = vec![Beam, Swim(1.0)];
            d.targets = vec![Players, Prey(&[e::SQUID, e::GLOW_SQUID, e::AXOLOTL])];
            d.motion = Motion::Swim;
            d.breathes_water = true;
            d.xp = 10;
            d.keeps = t.name == "elder_guardian";
        }
        "shulker" => {
            d.goals = vec![Shoot { shot: Shot::Bullet, speed: 0.0, every: 60, range: 16.0 }];
            d.motion = Motion::Still;
            d.keeps = true;
        }
        "silverfish" | "endermite" => {
            d.targets = vec![Revenge(true), Players];
            d.xp = 3 + 2 * (t.name == "silverfish") as u32;
        }
        "zoglin" => d.targets = vec![Revenge(false), Players, Any(ZOMBIE_PREY)],
        "warden" => {
            d.goals = vec![Melee(1.2), Wander(0.5, 120)];
            // blind: `devices/sculk.rs` gives it targets by what it hears
            d.targets = vec![Revenge(false)];
            d.keeps = true;
        }
        "creaking" => {
            d.goals = vec![Freeze, Melee(1.0), Wander(0.3, 120)];
            d.targets = vec![Players];
            d.xp = 0;
        }
        "wither" => {
            d.goals = vec![Shoot { shot: Shot::Skull, speed: 0.6, every: 40, range: 20.0 }, Flutter(1.0)];
            d.targets = vec![Revenge(false), Players, Any(ZOMBIE_PREY)];
            d.motion = Motion::Fly;
            d.keeps = true;
            d.xp = 50;
        }
        "ender_dragon" => {
            d.goals = vec![Swoop];
            d.targets = vec![Players];
            d.motion = Motion::Fly;
            d.keeps = true;
            d.xp = 12000;
        }
        "giant" | "mannequin" | "armor_stand" => {
            d.goals = vec![];
            d.targets = vec![];
            d.keeps = true;
        }
        _ => {}
    }
    d
}

pub(crate) static DEFS: LazyLock<Vec<Option<Def>>> =
    LazyLock::new(|| entity_types().iter().map(|t| (t.supers.contains(&"LivingEntity") && t.name != "player").then(|| define(t))).collect());

/// `None` for things that are not alive.
pub fn def(kind: u16) -> Option<&'static Def> {
    DEFS.get(kind as usize)?.as_ref()
}
