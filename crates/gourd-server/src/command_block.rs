//! Command blocks and minecarts with one: running their commands, chains, conditions, and the window to edit them.
//!
//! Everything about a block is in the NBT of its block entity, under vanilla's names. Commands are parsed once and kept.
use crate::blocks::offset;
use crate::commands::{Source, run_block};
use crate::entity::EntityId;
use crate::player::Player;
use crate::redstone::{container_changed, power_at};
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_data::{State, block, block_of, metadata as md, prop_on};
use gourd_protocol::{Nbt, Packet, Reader, Text};
use gourd_world::{BlockPos, Dim};

/// Minecarts wait this many ticks between two runs.
const CART_DELAY: u32 = 4;

/// May this player see and change command blocks?
pub fn allowed(p: &Player) -> bool {
    p.op_level >= 2 && p.creative()
}
/// Blocks nobody else may place or break: command, structure, jigsaw and test blocks.
pub fn protected(st: State) -> bool {
    matches!(block_of(st).class, "CommandBlock" | "StructureBlock" | "JigsawBlock" | "TestBlock" | "TestInstanceBlock")
}
pub fn is_command_block(st: State) -> bool {
    block_of(st).class == "CommandBlock"
}

fn data(s: &Server, src: Source) -> Option<&Nbt> {
    match src {
        Source::Block(dim, p) => s.world(dim).chunk_at(p)?.block_entities.get(&p).map(|b| &b.nbt),
        Source::Minecart(id) => s.body(id).map(|b| &b.nbt),
        _ => None,
    }
}
fn data_mut(s: &mut Server, src: Source) -> Option<&mut Nbt> {
    match src {
        Source::Block(dim, p) => {
            let c = s.world_mut(dim).chunk_at_mut(p)?;
            c.dirty = true;
            c.block_entities.get_mut(&p).map(|b| &mut b.nbt)
        }
        Source::Minecart(id) => s.body_mut(id).map(|b| &mut b.nbt),
        _ => None,
    }
}
fn flag(s: &Server, src: Source, key: &str) -> bool {
    data(s, src).and_then(|n| n.i64(key)) == Some(1)
}
fn set(s: &mut Server, src: Source, key: &str, v: impl Into<Nbt>) {
    if let Some(n) = data_mut(s, src) {
        n.set(key, v);
    }
}
/// What it is called in messages.
pub fn name(s: &Server, src: Source) -> Text {
    data(s, src).and_then(|n| n.get("CustomName")).map_or_else(|| "@".into(), Text::from_nbt)
}

/// The signal at a block may have changed, or it is new.
pub fn power(s: &mut Server, dim: Dim, p: BlockPos, placed: bool) {
    let (src, st) = (Source::Block(dim, p), s.block(dim, p));
    let track = s.rules.send_command_feedback;
    let Some(n) = data_mut(s, src) else { return };
    if placed && n.get("TrackOutput").is_none() {
        n.set("TrackOutput", track);
        n.set("auto", gourd_data::info(st).block == block::CHAIN_COMMAND_BLOCK);
        n.set("UpdateLastExecution", true);
    }
    let on = power_at(s, dim, p) > 0;
    if on == flag(s, src, "powered") {
        return;
    }
    set(s, src, "powered", on);
    if on && !flag(s, src, "auto") && gourd_data::info(st).block != block::CHAIN_COMMAND_BLOCK {
        wake(s, dim, p);
    }
}
fn wake(s: &mut Server, dim: Dim, p: BlockPos) {
    check(s, dim, p);
    s.schedule_tick(dim, p, 1);
}
/// Looks whether the condition holds: the block behind must have succeeded. Remembers it for the next run.
fn check(s: &mut Server, dim: Dim, p: BlockPos) -> bool {
    let st = s.block(dim, p);
    let met = !prop_on(st, "conditional") || {
        let behind = offset(p, facing(st) ^ 1);
        is_command_block(s.block(dim, behind)) && data(s, Source::Block(dim, behind)).and_then(|n| n.i64("SuccessCount")).unwrap_or(0) > 0
    };
    set(s, Source::Block(dim, p), "conditionMet", met);
    met
}
fn facing(st: State) -> usize {
    let name = gourd_data::prop(st, "facing").unwrap_or("north");
    ["down", "up", "north", "south", "west", "east"].iter().position(|f| *f == name).unwrap_or(2)
}

/// A scheduled tick of a command block.
pub fn run(s: &mut Server, dim: Dim, p: BlockPos, st: State) {
    let src = Source::Block(dim, p);
    let repeats = gourd_data::info(st).block == block::REPEATING_COMMAND_BLOCK;
    if !repeats && gourd_data::info(st).block != block::COMMAND_BLOCK {
        return;
    }
    let met = flag(s, src, "conditionMet");
    if repeats {
        check(s, dim, p);
    }
    if met {
        if command(s, src).is_empty() {
            set(s, src, "SuccessCount", 0)
        } else {
            perform(s, src);
        }
        chain(s, dim, p, facing(st));
    } else if prop_on(st, "conditional") {
        set(s, src, "SuccessCount", 0);
    }
    if repeats && (flag(s, src, "powered") || flag(s, src, "auto")) {
        s.schedule_tick(dim, p, 1);
    }
    container_changed(s, dim, p);
}
/// Runs the chain blocks a command block points to, each of which points to the next.
fn chain(s: &mut Server, dim: Dim, mut p: BlockPos, mut to: usize) {
    for _ in 0..s.rules.max_command_sequence_length {
        p = offset(p, to);
        let st = s.block(dim, p);
        let src = Source::Block(dim, p);
        if gourd_data::info(st).block != block::CHAIN_COMMAND_BLOCK || data(s, src).is_none() {
            return;
        }
        if flag(s, src, "powered") || flag(s, src, "auto") {
            if check(s, dim, p) {
                if !perform(s, src) {
                    return;
                }
                container_changed(s, dim, p);
            } else if prop_on(st, "conditional") {
                set(s, src, "SuccessCount", 0);
            }
        }
        to = facing(st);
    }
    tracing::warn!("a chain of command blocks near {p:?} was longer than {} steps", s.rules.max_command_sequence_length);
}
fn command(s: &Server, src: Source) -> String {
    data(s, src).and_then(|n| n.str("Command")).unwrap_or("").to_owned()
}
/// Runs the command, at most once per tick; false if it did already.
fn perform(s: &mut Server, src: Source) -> bool {
    let now = s.game_time as i64;
    if data(s, src).is_none_or(|n| n.i64("LastExecution") == Some(now)) {
        return false;
    }
    let line = command(s, src);
    let line = line.trim().trim_start_matches('/');
    let mut successes = 0;
    if line.eq_ignore_ascii_case("searge") {
        s.block_output.borrow_mut().push((src, "#itzlipofutzli".into()));
        successes = 1;
    } else if s.rules.command_blocks_work && !line.is_empty() {
        successes = run_block(s, src, line);
    }
    let said = std::mem::take(&mut *s.block_output.borrow_mut()).into_iter().rfind(|o| o.0 == src).map(|o| o.1);
    let time = clock();
    // the command may have removed its own block
    let Some(n) = data_mut(s, src) else { return true };
    n.set("SuccessCount", successes);
    if n.i64("TrackOutput") != Some(0)
        && let Some(t) = said
    {
        n.set("LastOutput", Text::plain(format!("[{time}] ")).append(t).to_nbt());
    }
    if n.i64("UpdateLastExecution") != Some(0) {
        n.set("LastExecution", now);
    } else {
        n.remove("LastExecution");
    }
    if let Source::Minecart(id) = src {
        show_cart(s, id);
    }
    true
}
/// Time of day in UTC.
fn clock() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{:02}:{:02}:{:02}", t / 3600 % 24, t / 60 % 60, t % 60)
}

/// Carts on powered activator rails.
pub fn tick(s: &mut Server) {
    let on_rail = |w: &crate::world::World, b: &crate::entity::Body| {
        let (x, y, z) = b.block_pos();
        let active = |st: State| gourd_data::info(st).block == block::ACTIVATOR_RAIL && prop_on(st, "powered");
        active(w.get((x, y, z))) || active(w.get((x, y - 1, z)))
    };
    let carts = s.worlds.iter().flat_map(|w| w.entities.values().map(move |e| (w, e)));
    let carts = carts.filter(|(w, e)| e.body.kind == gourd_data::entity::COMMAND_BLOCK_MINECART && !e.removed && on_rail(w, &e.body));
    let due: Vec<EntityId> = carts.filter(|(_, e)| e.body.age.is_multiple_of(CART_DELAY)).map(|(_, e)| e.body.id).collect();
    for id in due {
        s.contained(crate::contain::Culprit::Entity(id), |s| _ = perform(s, Source::Minecart(id)));
    }
}
/// The client opens the window of a cart by itself, from its metadata.
pub fn show_cart(s: &mut Server, id: EntityId) {
    let Some(b) = s.body_mut(id).filter(|b| b.kind == gourd_data::entity::COMMAND_BLOCK_MINECART) else { return };
    let command = b.nbt.str("Command").unwrap_or("").to_owned();
    let output = b.nbt.get("LastOutput").map_or_else(|| Text::plain(""), Text::from_nbt);
    b.meta.set(md::MINECART_COMMAND_BLOCK_DATA_ID_COMMAND_NAME, |p| p.string(&command));
    b.meta.set(md::MINECART_COMMAND_BLOCK_DATA_ID_LAST_OUTPUT, |p| p.text(&output));
}

/// Right click: true if it was a command block and the player may see it.
pub fn open(s: &mut Server, player: EntityId, dim: Dim, p: BlockPos, st: State) -> bool {
    let Some(pl) = s.players.get(&player).filter(|p| is_command_block(st) && allowed(p)) else { return false };
    let Some(b) = s.world(dim).chunk_at(p).and_then(|c| c.block_entities.get(&p)) else { return false };
    pl.send(Packet::new(s2c::BLOCK_ENTITY_DATA).pos(p).varint(b.kind as i32).nbt(&b.nbt));
    true
}
/// The window of a block was closed with "Done".
pub fn edit(s: &mut Server, player: EntityId, r: &mut Reader) -> anyhow::Result<()> {
    let (p, line, mode, flags) = (r.pos()?, r.string(32767)?.to_owned(), r.varint()?, r.u8()?);
    let Some(pl) = s.players.get(&player) else { return Ok(()) };
    if !allowed(pl) {
        pl.message(tr("advMode.notAllowed"));
        return Ok(());
    }
    let dim = pl.body.dim;
    let old = s.block(dim, p);
    if !is_command_block(old) || !s.world(dim).loaded(p) {
        return Ok(());
    }
    let block = ["chain_command_block", "repeating_command_block", "command_block"].get(mode as usize).unwrap_or(&"command_block");
    let mut st = gourd_data::block_by_name(block).map_or(old, |b| b.default);
    st = gourd_data::with(st, "facing", gourd_data::prop(old, "facing").unwrap_or("north"));
    st = gourd_data::with(st, "conditional", if flags & 2 != 0 { "true" } else { "false" });
    let src = Source::Block(dim, p);
    if st != old {
        let kept = data(s, src).cloned();
        s.set_block(dim, p, st);
        if let (Some(kept), Some(n)) = (kept, data_mut(s, src)) {
            *n = kept;
        }
    }
    save(s, player, src, &line, flags & 1 != 0);
    let (was, auto) = (flag(s, src, "auto"), flags & 4 != 0);
    set(s, src, "auto", auto);
    let powered = flag(s, src, "powered");
    let switched = gourd_data::info(st).block != gourd_data::info(old).block;
    let (chained, repeats) = (mode == 0, mode == 1);
    if !was && auto && !powered && !chained || switched && repeats && (powered || auto) {
        wake(s, dim, p);
    }
    Ok(())
}
pub fn edit_cart(s: &mut Server, player: EntityId, r: &mut Reader) -> anyhow::Result<()> {
    let (cart, line, track) = (r.varint()?, r.string(32767)?.to_owned(), r.bool()?);
    let Some(pl) = s.players.get(&player) else { return Ok(()) };
    if !allowed(pl) {
        pl.message(tr("advMode.notAllowed"));
    } else if s.body(cart).is_some_and(|b| b.kind == gourd_data::entity::COMMAND_BLOCK_MINECART && b.dim == pl.body.dim) {
        save(s, player, Source::Minecart(cart), &line, track);
        show_cart(s, cart);
    }
    Ok(())
}
fn save(s: &mut Server, player: EntityId, src: Source, line: &str, track: bool) {
    let Some(n) = data_mut(s, src) else { return };
    n.set("Command", line);
    n.set("SuccessCount", 0);
    n.set("TrackOutput", track);
    if !track {
        n.remove("LastOutput");
    }
    if !line.is_empty()
        && let Some(p) = s.players.get(&player)
    {
        let key = if s.rules.command_blocks_work { "advMode.setCommand.success" } else { "advMode.setCommand.disabled" };
        p.message(Text::translate(key, [line.into()]));
    }
}
fn tr(key: &str) -> Text {
    Text::translate(key, [])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    #[test]
    fn chains_and_conditions() {
        let mut s = Server::start(Config {
            address: "127.0.0.1:0".into(),
            online_mode: false,
            world_type: "flat".into(),
            world_dir: String::new(),
            plugin_dir: String::new(),
            spawn_mobs: false,
            ..Config::default()
        })
        .unwrap();
        s.load_chunk_now(Dim::Overworld, (0, 0));
        let at = |x: i32| (x, 100, 1);
        let place = |s: &mut Server, x: i32, block: &str, command: &str| {
            s.set_block(Dim::Overworld, at(x), gourd_data::parse_state(block).unwrap());
            set(s, Source::Block(Dim::Overworld, at(x)), "Command", command);
            set(s, Source::Block(Dim::Overworld, at(x)), "auto", block.starts_with("chain"));
        };
        place(&mut s, 1, "command_block[facing=east]", "/setblock 5 100 5 stone");
        place(&mut s, 2, "chain_command_block[facing=east,conditional=true]", "setblock 6 100 5 stone");
        place(&mut s, 3, "chain_command_block[facing=east,conditional=true]", "setblock 5 100 5 stone");
        place(&mut s, 4, "chain_command_block[facing=east,conditional=true]", "setblock 7 100 5 stone");
        s.set_block(Dim::Overworld, (1, 101, 1), gourd_data::parse_state("redstone_block").unwrap());
        (0..3).for_each(|_| s.tick());
        let block = |s: &Server, x: i32| gourd_data::block_of(s.block(Dim::Overworld, (x, 100, 5))).name;
        assert_eq!((block(&s, 5), block(&s, 6), block(&s, 7)), ("stone", "stone", "air"));
        let count = |s: &Server, x: i32| data(s, Source::Block(Dim::Overworld, at(x))).unwrap().i64("SuccessCount");
        assert_eq!([1, 2, 3, 4].map(|x| count(&s, x)), [Some(1), Some(1), Some(0), Some(0)]);
        let out = data(&s, Source::Block(Dim::Overworld, at(3))).unwrap().get("LastOutput").map(Text::from_nbt).unwrap();
        assert!(out.to_plain().ends_with("Could not set the block"), "{}", out.to_plain());
        // repeats while it is on
        place(&mut s, 1, "repeating_command_block[facing=up]", "scoreboard players add x n 1");
        s.run_captured("scoreboard objectives add n dummy");
        set(&mut s, Source::Block(Dim::Overworld, at(1)), "auto", true);
        wake(&mut s, Dim::Overworld, at(1));
        (0..10).for_each(|_| s.tick());
        assert!(s.scoreboard.get("x", "n").unwrap() >= 9);
    }
}
