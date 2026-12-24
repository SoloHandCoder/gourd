//! Sorts blocks into families that behave alike, once, so hot code can match on an enum instead of names.
use gourd_data::{State, blocks, info};
use std::sync::LazyLock;

macro_rules! families {
    ($($fam:ident: $($class:literal)*;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Family { Plain, $($fam),* }
        fn of_class(class: &str) -> Family {
            match class { $($($class)|* => Family::$fam,)* _ => Family::Plain }
        }
    };
}

families! {
    Stairs: "StairBlock" "WeatheringCopperStairBlock";
    Slab: "SlabBlock" "WeatheringCopperSlabBlock";
    Door: "DoorBlock" "WeatheringCopperDoorBlock";
    Trapdoor: "TrapDoorBlock" "WeatheringCopperTrapDoorBlock";
    Gate: "FenceGateBlock";
    Fence: "FenceBlock";
    Wall: "WallBlock";
    Bars: "IronBarsBlock" "StainedGlassPaneBlock" "WeatheringCopperBarsBlock";
    Chest: "ChestBlock" "TrappedChestBlock" "CopperChestBlock" "WeatheringCopperChestBlock";
    Bed: "BedBlock" "StrawBedBlock";
    Leaves: "LeavesBlock" "TintedParticleLeavesBlock" "UntintedParticleLeavesBlock" "MangroveLeavesBlock";
    Liquid: "LiquidBlock";
    BubbleColumn: "BubbleColumnBlock";
    // plants that need a certain block below, see `support`
    Plant: "VegetationBlock" "AzaleaBlock" "BushBlock" "DryVegetationBlock" "EyeblossomBlock" "FireflyBushBlock" "FlowerBedBlock" "FlowerBlock"
        "NetherFungusBlock" "NetherRootsBlock" "NetherSproutsBlock" "ShortDryGrassBlock" "TallDryGrassBlock" "TallGrassBlock"
        "WitherRoseBlock";
    Sapling: "SaplingBlock";
    Propagule: "MangrovePropaguleBlock";
    Stem: "StemBlock";
    AttachedStem: "AttachedStemBlock";
    Crop: "CropBlock" "BeetrootBlock" "CarrotBlock" "PotatoBlock" "TorchflowerCropBlock";
    PitcherCrop: "PitcherCropBlock";
    NetherWart: "NetherWartBlock";
    SweetBerries: "SweetBerryBushBlock";
    DoublePlant: "DoublePlantBlock" "TallFlowerBlock";
    SmallDripleaf: "SmallDripleafBlock";
    BigDripleaf: "BigDripleafBlock";
    BigDripleafStem: "BigDripleafStemBlock";
    Seagrass: "SeagrassBlock";
    TallSeagrass: "TallSeagrassBlock";
    SeaPickle: "SeaPickleBlock";
    LilyPad: "LilyPadBlock";
    Frogspawn: "FrogspawnBlock";
    Mushroom: "MushroomBlock";
    CactusFlower: "CactusFlowerBlock";
    // needs a full face below
    Floor: "LeafLitterBlock" "BaseCoralFanBlock" "BaseCoralPlantBlock";
    Coral: "CoralFanBlock" "CoralPlantBlock";
    CoralWall: "CoralWallFanBlock";
    CoralBlock: "CoralBlock";
    BambooSapling: "BambooSaplingBlock";
    Bamboo: "BambooStalkBlock";
    Cactus: "CactusBlock";
    SugarCane: "SugarCaneBlock";
    Cocoa: "CocoaBlock";
    ChorusFlower: "ChorusFlowerBlock";
    ChorusPlant: "ChorusPlantBlock";
    // heads and bodies of growing columns
    Vines: "KelpBlock" "TwistingVinesBlock" "WeepingVinesBlock" "CaveVinesBlock";
    VinesBody: "KelpPlantBlock" "TwistingVinesPlantBlock" "WeepingVinesPlantBlock" "CaveVinesPlantBlock";
    HangingMoss: "HangingMossBlock";
    HangingRoots: "HangingRootsBlock";
    SporeBlossom: "SporeBlossomBlock";
    Vine: "VineBlock";
    Multiface: "GlowLichenBlock" "MultifaceBlock" "SculkVeinBlock";
    MossyCarpet: "MossyCarpetBlock";
    HugeMushroom: "HugeMushroomBlock";
    // hangs on the block behind it: `facing` points away from the support
    Attached: "AmethystClusterBlock" "IceCrystalBlock" "BaseCoralWallFanBlock" "ShelfMushroomBlock" "TripWireHookBlock" "WallTorchBlock"
        "RedstoneWallTorchBlock" "LadderBlock";
    // like Attached but any solid block will do
    WallSign: "WallSignBlock" "WallBannerBlock";
    // stands on any solid block
    Standing: "StandingSignBlock" "BannerBlock" "CakeBlock" "CandleCakeBlock";
    HangingSign: "CeilingHangingSignBlock";
    Torch: "TorchBlock" "RedstoneTorchBlock";
    Candle: "CandleBlock";
    Lantern: "LanternBlock" "WeatheringLanternBlock";
    Bell: "BellBlock";
    // floor, wall or ceiling
    Switch: "ButtonBlock" "LeverBlock";
    Plate: "PressurePlateBlock" "WeightedPressurePlateBlock";
    Diode: "RepeaterBlock" "ComparatorBlock";
    Wire: "RedstoneWireBlock";
    Tripwire: "TripWireBlock";
    Rail: "RailBlock" "PoweredRailBlock" "DetectorRailBlock";
    Carpet: "CarpetBlock" "WoolCarpetBlock";
    Snow: "SnowLayerBlock";
    Snowy: "GrassBlock" "MyceliumBlock" "SnowyBlock";
    Farmland: "FarmlandBlock";
    Path: "PathBlock";
    Falling: "SandBlock" "ColoredFallingBlock" "AnvilBlock" "DragonEggBlock" "BrushableBlock";
    ConcretePowder: "ConcretePowderBlock";
    Scaffolding: "ScaffoldingBlock";
    Speleothem: "PointedDripstoneBlock" "SulfurSpikeBlock" "IcicleBlock";
    Fire: "FireBlock";
    SoulFire: "SoulFireBlock";
    Portal: "NetherPortalBlock";
    Ice: "IceBlock";
    CrackingIce: "FrostedIceBlock" "BrittleIceBlock";
    Sponge: "SpongeBlock";
    WetSponge: "WetSpongeBlock";
    Nylium: "NyliumBlock";
    Magma: "MagmaBlock" "SoulSandBlock";
    BuddingAmethyst: "BuddingAmethystBlock";
    Copper: "WeatheringCopperFullBlock" "WeatheringCopperGrateBlock" "WeatheringCopperBulbBlock" "WeatheringCopperChainBlock"
        "WeatheringCopperGolemStatueBlock" "WeatheringLightningRodBlock";
    TurtleEgg: "TurtleEggBlock";
    SnifferEgg: "SnifferEggBlock";
}

pub fn family(state: State) -> Family {
    static TABLE: LazyLock<Vec<Family>> = LazyLock::new(|| blocks().iter().map(|b| of_class(b.class)).collect());
    TABLE[info(state).block as usize]
}

/// `tagged!(state, "logs")`: constant time tag test, for places that run often.
macro_rules! tagged {
    ($state:expr, $tag:literal) => {{
        static SET: std::sync::LazyLock<Box<[bool]>> = std::sync::LazyLock::new(|| $crate::blocks::family::tag_table($tag));
        SET[gourd_data::info($state).block as usize]
    }};
}
pub(crate) use tagged;

pub fn tag_table(tag: &str) -> Box<[bool]> {
    let mut t = vec![false; blocks().len()].into_boxed_slice();
    gourd_data::tag("block", tag).iter().for_each(|b| t[*b as usize] = true);
    t
}

/// Can `plant` stand on `below`, as far as the kind of block goes?
pub fn supports(plant: State, below: State) -> bool {
    static TABLE: LazyLock<Vec<&'static [bool]>> = LazyLock::new(|| {
        let mut sets = gourd_data::fast::HashMap::<String, &'static [bool]>::default();
        let tag = |b: &gourd_data::Block| match b.class {
            "AzaleaBlock" => "supports_azalea".into(),
            "BambooSaplingBlock" | "BambooStalkBlock" => "supports_bamboo".into(),
            "DryVegetationBlock" | "ShortDryGrassBlock" | "TallDryGrassBlock" => "supports_dry_vegetation".into(),
            "CropBlock" | "BeetrootBlock" | "CarrotBlock" | "PotatoBlock" | "TorchflowerCropBlock" | "PitcherCropBlock" => "supports_crops".into(),
            "MangrovePropaguleBlock" => "supports_mangrove_propagule".into(),
            "NetherFungusBlock" | "NetherRootsBlock" | "NetherSproutsBlock" | "NetherWartBlock" | "WitherRoseBlock" => format!("supports_{}", b.name),
            "StemBlock" | "AttachedStemBlock" => format!("supports_{}", b.name.trim_start_matches("attached_")),
            _ => "supports_vegetation".into(),
        };
        blocks()
            .iter()
            .map(|b| {
                let t: String = tag(b);
                *sets.entry(t.clone()).or_insert_with(|| Box::leak(tag_table(&t)))
            })
            .collect()
    });
    TABLE[info(plant).block as usize][info(below).block as usize]
}
