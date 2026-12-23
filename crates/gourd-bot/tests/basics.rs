use gourd_bot::{Bot, TestServer};
use gourd_data::{item, packet::play_s2c as s2c, state};
use gourd_protocol::{ItemStack, Reader};

#[test]
fn join_build_and_chat() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    a.wait(s2c::LEVEL_CHUNK_WITH_LIGHT).unwrap();
    let mut b = Bot::join(s.addr, "Bob").unwrap();
    // each sees the other appear
    let seen = |bot: &mut Bot| bot.wait_for(|id, d| (id == s2c::ADD_ENTITY).then(|| Reader::new(d).varint().unwrap())).unwrap();
    assert_eq!(seen(&mut a), b.entity_id);
    assert_eq!(seen(&mut b), a.entity_id);

    a.chat("hi there");
    b.wait_message("hi there").unwrap();

    a.creative_set(36, ItemStack::new(item::STONE, 1));
    a.click_block((2, -61, 2), 1);
    assert_eq!(b.wait_block((2, -60, 2)).unwrap(), state::STONE);
    a.dig(0, (2, -60, 2), 1);
    assert_eq!(b.wait_block((2, -60, 2)).unwrap(), 0);
    a.wait(s2c::BLOCK_CHANGED_ACK).unwrap();

    a.move_to([3.5, -60.0, 0.5], true);
    b.wait_for(|id, d| (id == s2c::MOVE_ENTITY_POS || id == s2c::ENTITY_POSITION_SYNC).then(|| Reader::new(d).varint().unwrap())).unwrap();
    drop(a);
    b.wait_message("player.left").unwrap();
}

#[test]
fn same_name_replaces_old_session() {
    let s = TestServer::start(|_| {});
    let mut a = Bot::join(s.addr, "Alice").unwrap();
    let _b = Bot::join(s.addr, "Alice").unwrap();
    assert!(a.idle(3000).unwrap_err().to_string().contains("duplicate_login"));
}
