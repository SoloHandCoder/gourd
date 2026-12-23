//! Chat messages.
use crate::entity::EntityId;
use crate::events::Event;
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Packet, Text};

impl Server {
    pub fn broadcast_message(&self, t: Text) {
        tracing::info!("{}", t.to_plain());
        self.broadcast(Packet::new(s2c::SYSTEM_CHAT).text(&t).bool(false));
    }
    pub fn chat(&mut self, id: EntityId, message: String) {
        let Some(p) = self.players.get(&id) else { return };
        let name = p.profile.name.clone();
        let mut e = Event::Chat { player: id, message, cancelled: false };
        self.fire(&mut e);
        if let Event::Chat { message, cancelled: false, .. } = e {
            tracing::info!("<{name}> {message}");
            self.broadcast(Packet::new(s2c::SYSTEM_CHAT).text(&Text::translate("chat.type.text", [name.into(), message.into()])).bool(false));
        }
    }
    pub fn player_ran_command(&mut self, id: EntityId, line: String) {
        let Some(p) = self.players.get(&id) else { return };
        tracing::info!("{} ran /{line}", p.profile.name);
        crate::commands::run(self, crate::commands::Source::Player(id), &line);
    }
}
