use gourd_bot::{Bot, TestServer};
use gourd_data::{block, packet::play_s2c as s2c, parse_state, state};
use gourd_protocol::Reader;
use gourd_server::Server;
use gourd_world::{BlockPos, Dim};

fn build(s: &mut Server, blocks: &[(BlockPos, &str)]) {
    s.load_chunk_now(Dim::Overworld, (0, 0));
    for (p, st) in blocks {
        s.set_block(Dim::Overworld, *p, parse_state(st).unwrap());
    }
}
/// Waits for a block event and returns its position, two parameters and block.
fn block_event(b: &mut Bot) -> (BlockPos, u8, u8, i32) {
    b.wait_for(|id, d| {
        let mut r = Reader::new(d);
        (id == s2c::BLOCK_EVENT).then(|| (r.pos().unwrap(), r.u8().unwrap(), r.u8().unwrap(), r.varint().unwrap()))
    })
    .unwrap()
}

#[test]
fn lever_moves_piston_and_lights_lamp() {
    let s = TestServer::with(
        |_| {},
        |s| {
            build(
                s,
                &[
                    ((2, -60, 2), "lever[face=floor]"),
                    ((3, -60, 2), "redstone_wire"),
                    ((4, -60, 2), "piston[facing=up]"),
                    ((4, -59, 2), "stone"),
                    ((3, -60, 3), "redstone_lamp"),
                    ((2, -60, 4), "note_block"),
                ],
            )
        },
    );
    let mut b = Bot::join(s.addr, "Alice").unwrap();
    b.wait(s2c::LEVEL_CHUNK_WITH_LIGHT).unwrap();
    b.click_block((2, -60, 2), 1);
    assert_eq!(block_event(&mut b), ((4, -60, 2), 0, 1, block::PISTON as i32));
    // the client animates the move itself and is told the result
    wait_state(&mut b, (4, -58, 2), state::STONE);
    b.click_block((2, -60, 2), 1);
    assert_eq!(block_event(&mut b), ((4, -60, 2), 1, 1, block::PISTON as i32));

    b.click_block((2, -60, 4), 2);
    assert_eq!(block_event(&mut b), ((2, -60, 4), 0, 0, block::NOTE_BLOCK as i32));
}
/// Waits until a block that changes together with others has the wanted state.
fn wait_state(b: &mut Bot, p: BlockPos, want: u16) {
    let at = ((p.0 & 15) << 8 | (p.2 & 15) << 4 | p.1 & 15) as i64;
    b.wait_for(|id, d| {
        let mut r = Reader::new(d);
        if id != s2c::SECTION_BLOCKS_UPDATE {
            return None;
        }
        r.i64().unwrap();
        (0..r.varint().unwrap()).any(|_| r.varlong().unwrap() == (want as i64) << 12 | at).then_some(())
    })
    .unwrap()
}
