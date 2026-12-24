//! Placing and using blocks as a client does it.
use gourd_bot::{Bot, TestServer};
use gourd_data::{State, block_of, id_of, packet::play_c2s as c2s, packet::play_s2c as s2c, prop, state, state_string};
use gourd_protocol::{ItemStack, Nbt, Packet, Reader};
use gourd_world::BlockPos;
use std::collections::HashMap;

/// A bot that remembers every block it was told about.
struct Builder {
    bot: Bot,
    seen: HashMap<BlockPos, State>,
}
impl Builder {
    fn new(s: &TestServer) -> Self {
        let mut bot = Bot::join(s.addr, "Builder").unwrap();
        // changes in chunks that weren't sent yet come with the chunk, and those arrive in any order
        let mut missing = vec![(0, 0), (-1, 0), (0, -1), (-1, -1)];
        let arrived = |id, d: &bytes::Bytes| {
            let mut r = Reader::new(d);
            if id == s2c::LEVEL_CHUNK_WITH_LIGHT {
                let at = (r.i32().unwrap(), r.i32().unwrap());
                missing.retain(|c| *c != at);
            }
            missing.is_empty().then_some(())
        };
        bot.wait_for(arrived).unwrap();
        bot.move_to([0.5, -60.0, 0.5], true);
        Self { bot, seen: HashMap::new() }
    }
    fn hold(&mut self, item: &str) {
        let id = id_of("item", item).unwrap_or_else(|| panic!("no item {item}"));
        self.bot.creative_set(36, ItemStack::new(id, 1));
    }
    fn sync(&mut self) {
        // the answer to the second one comes a tick after everything before the first was handled
        for t in 0..2 {
            self.bot.send(Packet::new(c2s::PING_REQUEST).i64(t));
            self.bot.wait(s2c::PONG_RESPONSE).unwrap();
        }
        self.bot.idle(130).unwrap();
        for (id, d) in std::mem::take(&mut self.bot.log) {
            let mut r = Reader::new(&d);
            if id == s2c::BLOCK_UPDATE {
                let p = r.pos().unwrap();
                self.seen.insert(p, r.varint().unwrap() as State);
            } else if id == s2c::SECTION_BLOCKS_UPDATE {
                let at = r.i64().unwrap();
                let (x, z, y) = ((at >> 42) as i32, (at << 22 >> 42) as i32, (at << 44 >> 44) as i32);
                for _ in 0..r.varint().unwrap() {
                    let v = r.varlong().unwrap();
                    let (dx, dz, dy) = ((v >> 8 & 15) as i32, (v >> 4 & 15) as i32, (v & 15) as i32);
                    self.seen.insert((x * 16 + dx, y * 16 + dy, z * 16 + dz), (v >> 12) as State);
                }
            }
        }
    }
    /// Places `item` on a block face, or uses it there.
    fn click(&mut self, item: &str, p: BlockPos, face: i32, at: [f32; 3]) {
        self.hold(item);
        self.bot.click_at(p, face, at);
        self.sync();
    }
    #[track_caller]
    fn expect(&self, p: BlockPos, want: &str) {
        let have = self.seen.get(&p).copied().unwrap_or(0);
        let (name, props) = want.split_once('[').unwrap_or((want, ""));
        assert_eq!(block_of(have).name, name, "at {p:?}: {}", state_string(have));
        for (k, v) in props.trim_end_matches(']').split(',').filter_map(|p| p.split_once('=')) {
            assert_eq!(prop(have, k), Some(v), "{k} of {}", state_string(have));
        }
    }
    /// Places on the ground at (x, z), checks, and cleans up.
    #[track_caller]
    fn check(&mut self, item: &str, x: i32, z: i32, want: &str) {
        self.click(item, (x, -61, z), 1, [0.5, 1.0, 0.5]);
        self.expect((x, -60, z), want);
    }
}
const MID: [f32; 3] = [0.5; 3];

#[test]
fn orientation() {
    let s = TestServer::start(|_| {});
    let mut b = Builder::new(&s);
    // looking south
    b.bot.look(0.0, 0.0);
    b.check("oak_stairs", 2, 2, "oak_stairs[facing=south,half=bottom]");
    b.check("furnace", 2, 4, "furnace[facing=north]");
    b.check("oak_fence_gate", 0, 4, "oak_fence_gate[facing=south]");
    b.check("anvil", -2, 4, "anvil[facing=west]");
    b.check("repeater", -4, 4, "repeater[facing=north]");
    b.check("observer", -4, 2, "observer[facing=south]");
    b.check("piston", -2, 2, "piston[facing=north]");
    b.check("oak_sign", -4, 0, "oak_sign[rotation=8]");
    b.check("skeleton_skull", -4, -2, "skeleton_skull[rotation=0]");
    b.check("lantern", -2, -2, "lantern[hanging=false]");
    b.check("oak_log", 4, 0, "oak_log[axis=y]");
    // on the side of the log
    b.click("oak_log", (4, -60, 0), 5, MID);
    b.expect((5, -60, 0), "oak_log[axis=x]");
    b.click("torch", (4, -60, 0), 2, MID);
    b.expect((4, -60, -1), "wall_torch[facing=north]");
    b.click("ladder", (4, -60, 0), 3, MID);
    b.expect((4, -60, 1), "ladder[facing=south]");
    b.click("oak_button", (4, -60, 0), 4, MID);
    b.expect((3, -60, 0), "oak_button[facing=west,face=wall]");
    b.click("hopper", (5, -60, 0), 2, MID);
    b.expect((5, -60, -1), "hopper[facing=south]");
    b.click("oak_slab", (5, -60, 0), 5, [1.0, 0.8, 0.5]);
    b.expect((6, -60, 0), "oak_slab[type=top]");
    // the other half goes into the same block
    b.click("oak_slab", (6, -60, 0), 0, [0.5, 0.5, 0.5]);
    b.expect((6, -60, 0), "oak_slab[type=double]");
    b.click("oak_trapdoor", (5, -60, 0), 3, [0.5, 0.8, 1.0]);
    b.expect((5, -60, 1), "oak_trapdoor[facing=south,half=top]");
    // seeds need farmland, flowers soil
    b.click("wheat_seeds", (0, -61, -3), 1, MID);
    b.expect((0, -60, -3), "air");
    b.click("poppy", (2, -60, 4), 1, MID);
    b.expect((2, -59, 4), "air");
}

#[test]
fn doubles_and_use() {
    // dry farmland turns back into dirt by chance
    let s = TestServer::with(|_| {}, |s| s.rules.random_tick_speed = 0);
    let mut b = Builder::new(&s);
    b.bot.look(0.0, 0.0);
    b.check("oak_door", 2, 2, "oak_door[facing=south,half=lower,hinge=left]");
    b.expect((2, -59, 2), "oak_door[half=upper]");
    b.check("oak_door", 1, 2, "oak_door[half=lower,hinge=right]");
    b.click("air", (2, -59, 2), 2, MID);
    b.expect((2, -60, 2), "oak_door[open=true]");
    b.expect((2, -59, 2), "oak_door[open=true]");
    b.bot.dig(0, (2, -59, 2), 1);
    b.sync();
    b.expect((2, -60, 2), "air");
    b.check("red_bed", -2, 0, "red_bed[part=foot,facing=south]");
    b.expect((-2, -60, 1), "red_bed[part=head]");
    b.check("chest", 3, -2, "chest[type=single]");
    b.check("chest", 4, -2, "chest[type=right]");
    b.expect((3, -60, -2), "chest[type=left]");
    b.check("sunflower", 0, 3, "sunflower[half=lower]");
    b.expect((0, -59, 3), "sunflower[half=upper]");
    // stacking things in one block
    b.check("candle", -2, 3, "candle[candles=1]");
    b.click("candle", (-2, -60, 3), 1, MID);
    b.expect((-2, -60, 3), "candle[candles=2]");
    b.click("flint_and_steel", (-2, -60, 3), 1, MID);
    b.expect((-2, -60, 3), "candle[candles=2,lit=true]");
    b.click("air", (-2, -60, 3), 1, MID);
    b.expect((-2, -60, 3), "candle[lit=false]");
    // tools
    b.click("iron_hoe", (0, -61, -2), 1, MID);
    b.expect((0, -61, -2), "farmland");
    b.click("wheat_seeds", (0, -61, -2), 1, MID);
    b.expect((0, -60, -2), "wheat[age=0]");
    b.click("bone_meal", (0, -60, -2), 1, MID);
    assert_ne!(prop(b.seen[&(0, -60, -2)], "age"), Some("0"));
    b.click("iron_shovel", (1, -61, -2), 1, MID);
    b.expect((1, -61, -2), "dirt_path");
    b.check("oak_log", -3, -3, "oak_log");
    b.click("iron_axe", (-3, -60, -3), 1, MID);
    b.expect((-3, -60, -3), "stripped_oak_log[axis=y]");
    b.check("cauldron", 3, 0, "cauldron");
    b.click("water_bucket", (3, -60, 0), 1, MID);
    b.expect((3, -60, 0), "water_cauldron[level=3]");
    b.check("flower_pot", 4, 0, "flower_pot");
    b.click("poppy", (4, -60, 0), 1, MID);
    b.expect((4, -60, 0), "potted_poppy");
}

#[test]
fn signs() {
    let s = TestServer::start(|_| {});
    let mut b = Builder::new(&s);
    b.hold("oak_sign");
    b.bot.click_block((2, -61, 2), 1);
    let d = b.bot.wait(s2c::OPEN_SIGN_EDITOR).unwrap();
    assert_eq!(Reader::new(&d).pos().unwrap(), (2, -60, 2));
    b.bot.send(Packet::new(c2s::SIGN_UPDATE).pos((2, -60, 2)).string("hello").string("").string("wide").string("world").varint(1));
    let text = b.bot.wait_for(|id, d| {
        let mut r = Reader::new(d);
        let ours = id == s2c::BLOCK_ENTITY_DATA && r.pos().ok()? == (2, -60, 2) && r.varint().is_ok();
        ours.then(|| format!("{:?}", Nbt::read_network(&mut r))).filter(|t| t.contains("hello"))
    });
    let text = text.unwrap();
    assert!(text.contains("world"), "{text}");
    // nobody asked for this one
    b.bot.send(Packet::new(c2s::SIGN_UPDATE).pos((9, -60, 2)).string("a").string("b").string("c").string("d").varint(0));
    b.bot.idle(200).unwrap();
}

#[test]
fn buckets() {
    let s = TestServer::start(|_| {});
    let mut b = Builder::new(&s);
    // straight down onto the ground next to the bot, as the client does: use on block, then use
    b.bot.move_to([0.5, -60.0, 0.5], true);
    b.bot.look(0.0, 60.0);
    let target = (0, -61, 1);
    b.hold("water_bucket");
    b.bot.click_block(target, 1);
    b.bot.use_item();
    b.sync();
    b.expect((0, -60, 1), "water[level=0]");
    b.bot.idle(500).unwrap();
    b.sync();
    b.expect((1, -60, 1), "water[level=1]");
    b.hold("bucket");
    b.bot.use_item();
    b.bot.idle(3000).unwrap();
    b.sync();
    b.expect((0, -60, 1), "air");
    b.expect((1, -60, 1), "air");
    // creative players break only what they hit
    b.bot.dig(0, (3, -61, 3), 1);
    b.sync();
    assert_eq!(b.seen[&(3, -61, 3)], 0);
    b.check("sand", 3, 5, "sand");
    assert_ne!(b.seen[&(3, -60, 5)], state::AIR);
}

#[test]
fn pick_block() {
    let s = TestServer::start(|_| {});
    let mut b = Builder::new(&s);
    b.check("birch_planks", 2, 2, "birch_planks");
    b.click("air", (0, -61, 4), 1, MID);
    b.expect((0, -60, 4), "air");
    b.bot.send(Packet::new(c2s::PICK_ITEM_FROM_BLOCK).pos((2, -60, 2)).bool(false));
    b.bot.wait(s2c::SET_HELD_SLOT).unwrap();
    b.bot.click_block((0, -61, 4), 1);
    b.sync();
    b.expect((0, -60, 4), "birch_planks");
}
