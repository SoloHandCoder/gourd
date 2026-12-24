//! Payload channels: how servers and client mods talk. And players who are still joining.
use crate::rt::{Slot, act, report, rt};
use crate::{Outcome, Player, Result, Setup};
use gourd_plugin_types::{ConnectingChange, ConnectingInfo, Request};
use std::collections::BTreeMap;
use std::fmt::Display;

#[derive(Default)]
pub(crate) struct Handlers {
    joining: Slot<dyn FnMut(Connecting) -> Result>,
    payload: Slot<dyn FnMut(Connecting, &str, &[u8]) -> Result>,
    /// Those who may still send something.
    known: BTreeMap<u64, Connecting>,
}

/// A payload channel the plugin listens to, see [`Setup::channel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel(String);
impl Channel {
    pub fn name(&self) -> &str {
        &self.0
    }
    pub fn close(&self) {
        rt(|r| r.channels.remove(&self.0));
        act(Request::CloseChannel(self.0.clone()));
    }
}
impl Setup {
    /// Listens to what client mods send on a channel such as `"mymod:hello"`: `|player, data|`. Clients are told about the
    /// channel, so mods that check whether the server knows it find out. Answer with [`Player::send_payload`].
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.channel("mymod:hello", |player, data| {
    ///     let mut r = PacketReader::new(data);
    ///     log!("{player} uses version {} of the mod", r.varint()?);
    ///     player.send_payload("mymod:hello", &PacketWriter::new().string("welcome").finish());
    ///     Ok(())
    /// });
    /// # }
    /// ```
    /// Never trust the content: a changed client can send anything.
    #[track_caller]
    pub fn channel<R: Outcome>(&mut self, name: &str, mut f: impl FnMut(Player, &[u8]) -> R + 'static) -> Channel {
        rt(|r| r.channels.insert(name.into(), Slot::new(Box::new(move |p, d| f(p, d).into_result()))));
        act(Request::OpenChannel(name.into()));
        Channel(name.into())
    }
    /// Runs when someone is about to join, before they are a player: `|c|`. Some mods exchange settings at this point.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.channel("mymod:version", |_, _| ());
    /// server.on_connecting(|c| {
    ///     c.hold(); // wait for the answer
    ///     c.send_payload("mymod:version", &[1]);
    ///     after(seconds(5), move || c.kick("You need the mod MyMod"));
    /// });
    /// server.on_connecting_payload(|c, _channel, data| if data == [1] { c.release() });
    /// # }
    /// ```
    pub fn on_connecting<R: Outcome>(&mut self, mut f: impl FnMut(Connecting) -> R + 'static) {
        rt(|r| r.connecting.joining.clone()).set(Box::new(move |c| f(c).into_result()));
        act(Request::WatchConnecting);
    }
    /// Runs for what a client sends at that point on one of the plugin's channels: `|c, channel, data|`.
    pub fn on_connecting_payload<R: Outcome>(&mut self, mut f: impl FnMut(Connecting, &str, &[u8]) -> R + 'static) {
        rt(|r| r.connecting.payload.clone()).set(Box::new(move |c, n, d| f(c, n, d).into_result()));
        act(Request::WatchConnecting);
    }
}

/// Someone who is joining, see [`Setup::on_connecting`]. The functions do nothing once they are in or gone.
#[derive(Clone, Debug)]
pub struct Connecting(std::rc::Rc<ConnectingInfo>);
impl Connecting {
    pub fn name(&self) -> &str {
        &self.0.name
    }
    pub fn uuid(&self) -> u128 {
        self.0.uuid
    }
    /// IP address.
    pub fn address(&self) -> &str {
        &self.0.address
    }
    #[track_caller]
    fn change(&self, c: ConnectingChange) {
        act(Request::Connecting(self.0.id, c));
    }
    #[track_caller]
    pub fn send_payload(&self, channel: &str, data: &[u8]) {
        self.change(ConnectingChange::Payload(channel.into(), data.into()));
    }
    /// Keeps them waiting until [`release`](Self::release). They give up after 30 seconds.
    pub fn hold(&self) {
        self.change(ConnectingChange::Hold);
    }
    pub fn release(&self) {
        self.change(ConnectingChange::Release);
    }
    /// Doesn't let them in.
    pub fn kick(&self, reason: impl Display) {
        self.change(ConnectingChange::Kick(reason.to_string()));
    }
}
pub(crate) fn connecting(info: ConnectingInfo) {
    let c = Connecting(info.into());
    let h = rt(|r| {
        let known = &mut r.connecting.known;
        known.insert(c.0.id, c.clone());
        // numbers go up, so the first is the oldest
        if known.len() > 1000 {
            known.pop_first();
        }
        r.connecting.joining.clone()
    });
    h.run(|f| report("on_connecting", f(c)));
}
pub(crate) fn connecting_payload(id: u64, channel: &str, data: &[u8]) {
    let (h, c) = rt(|r| (r.connecting.payload.clone(), r.connecting.known.get(&id).cloned()));
    if let Some(c) = c {
        h.run(|f| report("on_connecting_payload", f(c, channel, data)));
    }
}
