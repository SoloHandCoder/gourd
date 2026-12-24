//! Things plugins can react to. Fired from the game thread at the point where they can still be changed.
use crate::entity::{EntityId, Vec3};
use crate::server::Server;
use gourd_data::State;
use gourd_protocol::{ItemStack, Text};
use gourd_world::{BlockPos, Dim};

#[derive(Clone, Debug)]
pub enum Event {
    Join {
        player: EntityId,
        message: Option<Text>,
    },
    Quit {
        player: EntityId,
        message: Option<Text>,
    },
    Chat {
        player: EntityId,
        message: String,
        /// Replaces the vanilla look; `{player}` and `{message}` stand for the parts.
        format: Option<String>,
        cancelled: bool,
    },
    /// A command line without the slash.
    Command {
        player: EntityId,
        command: String,
        cancelled: bool,
    },
    Move {
        player: EntityId,
        from: Vec3,
        to: Vec3,
        cancelled: bool,
    },
    BlockBreak {
        player: EntityId,
        pos: BlockPos,
        state: State,
        cancelled: bool,
    },
    BlockPlace {
        player: EntityId,
        pos: BlockPos,
        state: State,
        cancelled: bool,
    },
    /// Right click on a block.
    Interact {
        player: EntityId,
        pos: BlockPos,
        cancelled: bool,
    },
    /// Left click on a block, before digging starts.
    HitBlock {
        player: EntityId,
        pos: BlockPos,
        cancelled: bool,
    },
    /// Right click with an item in the air.
    UseItem {
        player: EntityId,
        hand: i32,
        cancelled: bool,
    },
    /// Any left click.
    Swing {
        player: EntityId,
    },
    /// Right click on an entity.
    InteractEntity {
        player: EntityId,
        target: EntityId,
        cancelled: bool,
    },
    /// Any living entity being hurt; `source` is the attacker if there is one.
    Damage {
        target: EntityId,
        source: Option<EntityId>,
        amount: f32,
        cancelled: bool,
    },
    Death {
        entity: EntityId,
        killer: Option<EntityId>,
    },
    /// The respawn button was pressed. `place` overrides the vanilla spawn point: position, yaw, pitch.
    Respawn {
        player: EntityId,
        place: Option<(Dim, Vec3, f32, f32)>,
    },
    DropItem {
        player: EntityId,
        item: ItemStack,
        cancelled: bool,
    },
    PickupItem {
        player: EntityId,
        item: ItemStack,
        cancelled: bool,
    },
    /// Click in a normal window, before it does anything.
    InventoryClick {
        player: EntityId,
        slot: i32,
        button: i32,
        cancelled: bool,
    },
    /// A click in a menu opened with `containers::open_custom`. Slots after the menu's own are the player's.
    MenuClick {
        player: EntityId,
        menu: u64,
        slot: i32,
        /// 0 left, 1 right, 2 middle.
        button: i32,
    },
    /// Such a window was closed, by the player or because another one opened.
    MenuClose {
        player: EntityId,
        menu: u64,
    },
    MobSpawn {
        entity: EntityId,
        cancelled: bool,
    },
    Sneak {
        player: EntityId,
        sneaking: bool,
    },
    ToggleFlight {
        player: EntityId,
        flying: bool,
        cancelled: bool,
    },
    HotbarChange {
        player: EntityId,
        slot: u8,
    },
    Explode {
        dim: Dim,
        pos: Vec3,
        power: f32,
        source: Option<EntityId>,
        cancelled: bool,
    },
    ProjectileHit {
        projectile: EntityId,
        shooter: Option<EntityId>,
        pos: Vec3,
        target: Option<EntityId>,
    },
    Tick,
    /// Eating or drinking is about to end.
    Consume {
        player: EntityId,
        hand: i32,
        cancelled: bool,
    },
}
/// What plugins can ask and change while someone is hurt or dies.
#[derive(Clone, Debug, Default)]
pub struct Harm {
    /// Name of the damage type.
    pub cause: &'static str,
    pub message: Option<gourd_protocol::Text>,
    pub drops: gourd_plugin_types::DeathDrops,
    /// Who dies of what.
    pub victim: Option<(EntityId, crate::survival::Cause)>,
    /// The items they leave, once a plugin asked for them.
    pub items: Option<Vec<ItemStack>>,
}

impl Event {
    pub fn is_cancelled(&self) -> bool {
        use Event::*;
        match self {
            Chat { cancelled, .. }
            | Command { cancelled, .. }
            | Move { cancelled, .. }
            | BlockBreak { cancelled, .. }
            | BlockPlace { cancelled, .. }
            | Interact { cancelled, .. }
            | HitBlock { cancelled, .. }
            | UseItem { cancelled, .. }
            | InteractEntity { cancelled, .. }
            | Damage { cancelled, .. }
            | DropItem { cancelled, .. }
            | PickupItem { cancelled, .. }
            | InventoryClick { cancelled, .. }
            | MobSpawn { cancelled, .. }
            | Consume { cancelled, .. }
            | ToggleFlight { cancelled, .. }
            | Explode { cancelled, .. } => *cancelled,
            _ => false,
        }
    }
}

impl Server {
    /// Runs all plugin handlers; read the (possibly changed) event afterwards.
    pub fn fire(&mut self, e: &mut Event) {
        crate::plugins::fire(self, e);
    }
    /// Fires a damage or death event. Handlers can ask about `harm` and change it.
    pub fn fire_harm(&mut self, e: &mut Event, harm: Harm) -> Harm {
        let outer = self.plugins.harm.replace(harm);
        self.fire(e);
        std::mem::replace(&mut self.plugins.harm, outer).unwrap_or_default()
    }
    /// Fires an event that can be cancelled and tells whether it may happen. Also false if its player was kicked meanwhile.
    pub fn allowed(&mut self, mut e: Event) -> bool {
        self.fire(&mut e);
        use Event::*;
        let here = match &e {
            HitBlock { player, .. }
            | UseItem { player, .. }
            | InteractEntity { player, .. }
            | DropItem { player, .. }
            | PickupItem { player, .. }
            | InventoryClick { player, .. }
            | Consume { player, .. }
            | ToggleFlight { player, .. } => self.players.contains_key(player),
            _ => true,
        };
        here && !e.is_cancelled()
    }
}
