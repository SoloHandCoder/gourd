//! Things plugins can react to. Fired from the game thread at the point where they can still be changed.
use crate::entity::{EntityId, Vec3};
use crate::server::Server;
use gourd_data::State;
use gourd_protocol::Text;
use gourd_world::BlockPos;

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
    /// A click in a menu opened with `containers::open_custom`. Slots after the menu's own are the player's.
    MenuClick {
        player: EntityId,
        menu: u64,
        slot: i32,
        /// 0 left, 1 right, 2 middle.
        button: i32,
    },
}

impl Server {
    /// Runs all plugin handlers; read the (possibly changed) event afterwards.
    pub fn fire(&mut self, e: &mut Event) {
        crate::plugins::fire(self, e);
    }
}
