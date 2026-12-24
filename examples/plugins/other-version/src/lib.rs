//! Lets clients with the protocol number 100000 in. Their packets are the same as those of this version, but for one thing:
//! they number the packets of the play state one higher. That is the smallest example of a translator; a real one changes
//! the content of most packets, too.
//!
//! The owner has to allow `translate`; the server log says how.
use gourd_plugin::*;

const PROTOCOL: i32 = 100_000;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Handshake,
    Status,
    Login,
    Configuration,
    Play,
}
struct OneHigher {
    state: State,
    login_done: i32,
    configuration_done: i32,
}

impl Translator for OneHigher {
    fn new(_: Client) -> Self {
        Self {
            state: State::Handshake,
            login_done: packet_id("login_c2s", "login_acknowledged"),
            configuration_done: packet_id("configuration_c2s", "finish_configuration"),
        }
    }
    fn from_client(&mut self, packet: Packet, wire: &mut Wire) -> Result {
        match (self.state, packet.id) {
            (State::Handshake, _) => {
                let mut r = packet.reader();
                let (_protocol, _address, _port) = (r.varint()?, r.string()?, r.u16()?);
                self.state = if r.varint()? == 1 { State::Status } else { State::Login };
                wire.pass();
            }
            (State::Login, id) if id == self.login_done => {
                self.state = State::Configuration;
                wire.pass();
            }
            (State::Configuration, id) if id == self.configuration_done => {
                self.state = State::Play;
                wire.pass();
            }
            (State::Play, id) => wire.pass_as(id - 1),
            _ => wire.pass(),
        }
        Ok(())
    }
    fn from_server(&mut self, packet: Packet, wire: &mut Wire) -> Result {
        match self.state {
            State::Play => wire.pass_as(packet.id + 1),
            _ => wire.pass(),
        }
        Ok(())
    }
}

#[plugin(name = "Other Version")]
fn main(server: &mut Setup) -> Result {
    if server.needs([Permit::Translate]) {
        server.translator::<OneHigher>(&[PROTOCOL])?;
    }
    Ok(())
}
