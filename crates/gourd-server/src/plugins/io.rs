//! Answers [`Io`]: what every part of a plugin can use on its own thread, without the game.
use super::api;
use super::instance::Ctx;
use super::workers::{Event, Job, Mailbox, Shared};
use gourd_plugin_types::{Io, MAIN, Request, encode};
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `None` when there is nothing to say.
type Answer = Result<Option<Vec<u8>>, String>;

fn data<T: Serialize>(v: T) -> Answer {
    Ok(Some(encode(&v)))
}
fn done(r: Result<(), String>) -> Answer {
    r.map(|_| None)
}

pub fn answer(c: &mut Ctx, io: Io) -> Answer {
    // these are frequent
    match io {
        Io::ToServer { conn, data } => return done(c.local.send_server(conn, data)),
        Io::ToClient { conn, data } => return done(c.local.send_client(conn, data)),
        Io::Pass(i, id) => return done(c.local.pass(i, id)),
        _ => {}
    }
    let shared = c.shared.clone().ok_or("too early for this")?;
    match io {
        Io::UdpSend { socket, to, data } => return done(shared.udp_send(socket, to, data)),
        Io::PlayerPacket { conn, data } => return done(shared.player_packet(conn, data)),
        Io::Send { to, data } => return done(shared.send(c.local.id, to, data)),
        Io::AesGcm { encrypt, key, nonce, extra, data } => return super::ciphers::gcm(encrypt, key, nonce, extra, data).map(Some),
        Io::AesCtr { key, counter, offset, data } => return super::ciphers::ctr(key, counter, offset, data).map(Some),
        _ => {}
    }
    // a slow disk is not the plugin's fault
    let disk = matches!(io, Io::ReadFile(_) | Io::WriteFile(..) | Io::AppendFile(..) | Io::DeleteFile(_) | Io::ListFiles(_));
    let start = Instant::now();
    let r = slow(c, &shared, io);
    if disk {
        c.excluded += start.elapsed();
    }
    r
}

fn slow(c: &mut Ctx, shared: &Arc<Shared>, io: Io) -> Answer {
    let me = c.local.id;
    let worker = |what: &str| if me == MAIN { Err(format!("{what} only works in a worker, see start_worker")) } else { Ok(()) };
    // the game doesn't wait for the disk to confirm, workers do
    let sync = me != MAIN;
    let folder = || shared.folder.as_ref().ok_or("this server keeps nothing on disk".to_string());
    let mailbox = || shared.mailbox(me).ok_or("the plugin is being stopped".to_string());
    match io {
        Io::Random(n) => {
            let mut b = vec![0; n.min(1 << 20) as usize];
            rand::RngCore::fill_bytes(&mut rand::rng(), &mut b);
            Ok(Some(b))
        }
        Io::ReadFile(name) => folder()?.read(name).map(Some),
        Io::WriteFile(name, d) => done(folder()?.write(name, d, sync)),
        Io::AppendFile(name, d) => done(folder()?.append(name, d, sync)),
        Io::DeleteFile(name) => folder()?.delete(name).map(|was| Some(vec![was as u8])),
        Io::ListFiles(dir) => data(folder()?.list(dir)?),

        Io::StartWorker { entry, f, input } => {
            if me != MAIN {
                return Err("a worker can't start more workers, only the main part of the plugin".into());
            }
            data(shared.start_worker(Job { entry, f, input: input.to_vec(), translator: false })?)
        }
        Io::StopWorker(id) => {
            shared.stop_worker(id);
            Ok(None)
        }
        Io::Timer { id, delay, period } => {
            worker("this timer")?;
            c.local.timers.set(id, Duration::from_micros(delay), Duration::from_micros(period));
            Ok(None)
        }

        Io::UdpListen(port) => {
            worker("a socket")?;
            data(shared.udp_listen(me, &mailbox()?, shared.game_address(port))?)
        }
        Io::UdpListenAt(address) => {
            worker("a socket")?;
            data(shared.udp_listen(me, &mailbox()?, address)?)
        }
        Io::UdpWaiting(socket) => data(shared.udp_waiting(socket)),
        Io::TcpListen(port) => {
            worker("a socket")?;
            data(shared.tcp_listen(me, &mailbox()?, port)?)
        }
        Io::TcpConnect(to) => {
            worker("a socket")?;
            data(shared.tcp_connect(me, &mailbox()?, to)?)
        }
        Io::TcpSend { socket, data } => done(shared.tcp_send(socket, data)),
        Io::LocalAddr(socket) => data(shared.local_address(socket)?),
        Io::TcpHere(socket) => data(shared.tcp_here(socket)?),
        Io::CloseSocket(socket) => {
            shared.close_socket(socket);
            Ok(None)
        }
        Io::Http(r) => data(shared.http(&mailbox()?, r)?),

        Io::JoinPlayer(p) => {
            worker("this")?;
            data(shared.join_player(me, mailbox()?, p)?)
        }
        Io::PlayerLeave(conn) => {
            shared.player_leave(conn);
            Ok(None)
        }
        Io::CloseClient(conn) => {
            c.local.close_client(conn);
            Ok(None)
        }

        Io::Registry(name) if name.starts_with("tag/") => data(tag_names(&name[4..])),
        Io::Registry(name) => data(match name.strip_prefix("packet/") {
            Some(state) => gourd_data::packet::NAMES.iter().find(|n| n.0 == state).map_or(&[][..], |n| n.1),
            None => gourd_data::registry(name),
        }),
        Io::BlockStates => {
            let names = (0..gourd_data::state_count()).map(|s| gourd_data::strip_ns(&gourd_data::state_string(s as u16)).to_owned());
            data(names.collect::<Vec<_>>())
        }
        Io::Texts => {
            let all = gourd_data::LANG.as_object().into_iter().flatten();
            data(all.filter_map(|(k, v)| Some((k.as_str(), v.as_str()?))).collect::<Vec<_>>())
        }
        _ => Err("the server doesn't understand this".into()),
    }
}

/// `item` gives the tags of items, `item/planks` what is in one of them.
fn tag_names(what: &str) -> Vec<&'static str> {
    let find = |(registry, tags): (&String, &'static gourd_data::Tags)| {
        let tag = what.strip_prefix(registry.as_str())?;
        if tag.is_empty() {
            return Some(tags.keys().map(|t| t.as_str()).collect());
        }
        let ids = tags.get(tag.strip_prefix('/')?)?;
        Some(ids.iter().map(|i| gourd_data::name_of(registry, *i)).collect())
    };
    gourd_data::TAGS.iter().find_map(|t| find(t)).unwrap_or_default()
}

/// The normal requests, as far as they work without the game.
pub fn worker_request(c: &mut Ctx, r: Request) -> Result<Vec<u8>, String> {
    let tick = |n: u32| Duration::from_millis(50) * n;
    let ok = || Ok(encode(&Ok::<_, String>(())));
    match r {
        Request::Log(level, m) => {
            let name = c.shared.as_ref().map_or("", |s| &s.name);
            api::log(name, level, &m);
            ok()
        }
        Request::Timer { id, delay, period } => {
            c.local.timers.set(id, tick(delay), tick(period));
            ok()
        }
        Request::CancelTimer(id) => {
            c.local.timers.cancel(id);
            ok()
        }
        r => api::facts(r)
            .unwrap_or_else(|| Err("a worker can't see or change the game. Send a message to the main part of the plugin instead".into())),
    }
}

impl Shared {
    /// Hands a message to another part of the plugin.
    fn send(&self, from: u32, to: u32, data: &[u8]) -> Result<(), String> {
        let to = self.mailbox(to).ok_or("this part of the plugin doesn't run any more")?;
        if to.waiting(data.len()) > Mailbox::LIMIT {
            return Err("too many messages are waiting there already".into());
        }
        to.push(Event::Message { from, data: data.to_vec() });
        Ok(())
    }
}
