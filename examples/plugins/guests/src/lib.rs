//! `/guest add <name>` lets a player join who has no client: the plugin plays for them. They stand around and jump when
//! someone writes in chat. The same way a real plugin can translate for clients of another game.
//!
//! The owner has to allow `virtual_players`; the server log says how.
use gourd_plugin::*;
use std::collections::HashMap;

#[data]
enum Order {
    Join(String),
    Leave(String),
    Jump,
}

#[plugin(name = "Guests")]
fn main(server: &mut Setup) -> Result {
    if !server.needs([Permit::VirtualPlayers]) {
        return Ok(());
    }
    let worker = start_worker(guests, ())?;
    server.command("guest add <name>", move |ctx| worker.send(&Order::Join(ctx.arg("name")?))).op();
    server.command("guest remove <name>", move |ctx| worker.send(&Order::Leave(ctx.arg("name")?))).op();
    server.on_chat(move |_| worker.send(&Order::Jump));
    Ok(())
}

struct Guest {
    connection: PlayerConnection,
    position: Shared<[f64; 3]>,
}

fn guests(worker: Worker, _: ()) {
    let online = shared(HashMap::<String, Guest>::new());
    let walk = packet_id("play_c2s", "move_player_pos");
    let step = move |guest: &Guest, up: f64| {
        let [x, y, z] = guest.position.get();
        guest.connection.send(walk, &PacketWriter::new().f64(x).f64(y + up).f64(z).u8((up == 0.0) as u8).finish())
    };
    worker.on_message(move |order: Order| {
        match order {
            Order::Join(name) => {
                let guest = join(worker, &name)?;
                let forget = name.clone();
                guest.connection.on_close(move || drop(online.edit(|o| o.remove(&forget))));
                online.edit(|o| o.insert(name, guest));
            }
            Order::Leave(name) => {
                if let Some(guest) = online.edit(|o| o.remove(&name)) {
                    guest.connection.leave();
                }
            }
            Order::Jump => {
                online.edit(|o| o.values().try_for_each(|g| step(g, 0.4)))?;
                after(ticks(6), move || online.edit(|o| o.values().try_for_each(|g| step(g, 0.0))));
            }
        }
        Ok(())
    });
}

fn join(worker: Worker, name: &str) -> Result<Guest> {
    // a real plugin would know who this is; here the name decides
    let uuid = name.bytes().fold(0x6775_6573_7400_4000_8000_0000_0000_0000, |id: u128, b| id.rotate_left(5) ^ b as u128);
    let connection = worker.join_player(VirtualPlayer::new(name, uuid, "127.0.0.1:1".parse()?))?;
    let position = shared([0.0; 3]);
    // what a client has to answer, or the server would think that it is gone
    let [alive, chunks, teleport] = ["keep_alive", "chunk_batch_finished", "player_position"].map(|n| packet_id("play_s2c", n));
    let [still_alive, chunks_done, teleported] = ["keep_alive", "chunk_batch_received", "accept_teleportation"].map(|n| packet_id("play_c2s", n));
    connection.on_packet(move |packet| {
        if packet.id == alive {
            connection.send(still_alive, packet.data)?;
        } else if packet.id == chunks {
            connection.send(chunks_done, &PacketWriter::new().f32(9.0).finish())?;
        } else if packet.id == teleport {
            let mut r = packet.reader();
            let number = r.varint()?;
            let to = [r.f64()?, r.f64()?, r.f64()?];
            position.set(to);
            let answer = PacketWriter::new().varint(number).f64(to[0]).f64(to[1]).f64(to[2]).f32(0.0).f32(0.0);
            connection.send(teleported, &answer.finish())?;
        }
        Ok(())
    });
    Ok(Guest { connection, position })
}
