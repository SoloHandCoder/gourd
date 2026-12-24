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
        let message = crate::plugins::text::clean(&message);
        let Some(p) = self.players.get(&id) else { return };
        let name = p.profile.name.clone();
        let mut e = Event::Chat { player: id, message: message.clone(), format: None, cancelled: false };
        self.fire(&mut e);
        if let Event::Chat { message: new, format, cancelled: false, .. } = e {
            // colour codes count only if a plugin wrote them
            let new = if new == message { crate::plugins::text::plain(&new) } else { new };
            let text = match format {
                Some(f) => crate::plugins::text::parse(&f.replace("{player}", &name).replace("{message}", &new)),
                None => Text::translate("chat.type.text", [name.clone().into(), crate::plugins::text::parse(&new)]),
            };
            tracing::info!("<{name}> {message}");
            self.broadcast(Packet::new(s2c::SYSTEM_CHAT).text(&text).bool(false));
        }
    }
    pub fn player_ran_command(&mut self, id: EntityId, line: String) {
        let mut e = Event::Command { player: id, command: crate::plugins::text::clean(&line), cancelled: false };
        self.fire(&mut e);
        let Event::Command { command: line, cancelled: false, .. } = e else { return };
        let Some(p) = self.players.get(&id) else { return };
        tracing::info!("{} ran /{}", p.profile.name, self.commands.loggable(&line));
        crate::commands::run(self, crate::commands::Source::Player(id), &line);
    }
}
