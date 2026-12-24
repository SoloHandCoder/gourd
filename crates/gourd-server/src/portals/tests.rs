use super::nether::Frame;
use super::*;
use crate::config::Config;
use gourd_data::{item, parse_state, state};
use gourd_protocol::ItemStack;
use std::time::{Duration, Instant};

const O: Dim = Dim::Overworld;

fn server(dir: &str) -> Server {
    let c = Config {
        address: "127.0.0.1:0".into(),
        online_mode: false,
        world_dir: dir.into(),
        plugin_dir: String::new(),
        world_type: "flat".into(),
        spawn_mobs: false,
        ..Config::default()
    };
    Server::start(c).unwrap()
}
/// Ticks until something happens; chunks load in the background, so there is no fixed number of ticks.
#[track_caller]
fn until(s: &mut Server, mut done: impl FnMut(&mut Server) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done(s) {
        assert!(Instant::now() < end, "it never happened");
        s.tick();
        std::thread::sleep(Duration::from_millis(1));
    }
}
/// Lights a portal of the given inner size standing on the ground at `corner`.
fn portal(s: &mut Server, dim: Dim, (x, y, z): BlockPos, width: i32, height: i32, along_x: bool) {
    let at = |i: i32, h: i32| if along_x { (x + i, y + h, z) } else { (x, y + h, z + i) };
    for (i, h) in (-1..=width).flat_map(|i| (-1..=height).map(move |h| (i, h))) {
        if i == -1 || i == width || h == -1 || h == height {
            s.set_block(dim, at(i, h), state::OBSIDIAN);
        }
    }
    assert!(crate::blocks::fire::ignite(s, dim, at(width / 2, 0), None));
}
fn drop(s: &mut Server, dim: Dim, pos: Vec3) -> EntityId {
    s.drop_item(dim, pos, [0.0; 3], ItemStack::new(item::DIAMOND, 1), 0).unwrap()
}

#[test]
fn frames_of_all_sizes() {
    let mut s = server("");
    for (cx, cz) in (-1..=5).flat_map(|x| (-1..=2).map(move |z| (x, z))) {
        s.load_chunk_now(O, (cx, cz));
    }
    for (x, w, h, along_x) in [(2, 2, 3, true), (32, 21, 21, false), (62, 5, 4, true)] {
        portal(&mut s, O, (x, -59, 2), w, h, along_x);
        let f = Frame::around(s.world(O), (x, -58, 2)).unwrap();
        assert_eq!(f, Frame { corner: (x, -59, 2), width: w, height: h, along_x });
        assert_eq!(s.world(O).portals.values().map(Vec::len).sum::<usize>(), (w * h) as usize);
        s.set_block(O, (x, -60, 2), 0);
        assert!(s.world(O).portals.values().all(Vec::is_empty), "a broken frame ends the portal");
    }
}

#[test]
fn items_go_there_and_back() {
    let mut s = server("");
    let (cx, cz) = (100, -50);
    s.hold_chunks(O, (cx, cz), 1, 1_000_000);
    until(&mut s, |s| s.hold_chunks(O, (cx, cz), 1, 1_000_000));
    let corner = (cx * 16 + 4, -59, cz * 16 + 4);
    portal(&mut s, O, corner, 2, 3, false);
    let id = drop(&mut s, O, [corner.0 as f64 + 0.5, -59.0, corner.2 as f64 + 1.0]);
    until(&mut s, |s| s.body(id).unwrap().dim == Dim::Nether);
    let there = s.body(id).unwrap().pos;
    let ideal = [corner.0 as f64 / 8.0, corner.2 as f64 / 8.0];
    assert!((there[0] - ideal[0]).abs() < 17.0 && (there[2] - ideal[1]).abs() < 17.0, "{there:?}");
    let list = &s.world(Dim::Nether).portals;
    assert_eq!(list.values().map(Vec::len).sum::<usize>(), 6, "a portal of 2x3 was built");
    let built = *list.values().flatten().next().unwrap();
    assert!(!Frame::around(s.world(Dim::Nether), built).unwrap().along_x, "it keeps its direction");
    // the way back leads to the old portal, and the next item uses the new one
    s.body_mut(id).unwrap().portal.cooldown = 0;
    until(&mut s, |s| s.body(id).unwrap().dim == O);
    let back = s.body(id).unwrap().pos;
    assert!((back[0] - corner.0 as f64 - 0.5).abs() < 1.0 && (back[2] - corner.2 as f64 - 1.0).abs() < 1.5, "{back:?}");
    // out of the way, or both become one
    s.entity_mut(id).unwrap().removed = true;
    let next = drop(&mut s, O, [corner.0 as f64 + 0.5, -59.0, corner.2 as f64 + 1.0]);
    until(&mut s, |s| s.body(next).unwrap().dim == Dim::Nether);
    assert_eq!(s.world(Dim::Nether).portals.values().map(Vec::len).sum::<usize>(), 6);
}

#[test]
fn unloaded_portals_are_found() {
    let dir = std::env::temp_dir().join(format!("gourd-portals-{}", std::process::id()));
    let path = dir.to_str().unwrap();
    let mut s = server(path);
    until(&mut s, |s| s.hold_chunks(O, (0, 0), 1, 1_000_000));
    until(&mut s, |s| s.hold_chunks(Dim::Nether, (0, 0), 1, 1_000_000));
    portal(&mut s, O, (4, -59, 4), 2, 3, true);
    portal(&mut s, Dim::Nether, (7, 10, 7), 2, 3, false);
    s.save_and_close();
    std::mem::drop(s);
    let mut s = server(path);
    until(&mut s, |s| s.hold_chunks(O, (0, 0), 0, 1_000_000));
    assert!(s.world(Dim::Nether).portals.is_empty());
    let id = drop(&mut s, O, [5.0, -59.0, 4.5]);
    until(&mut s, |s| s.body(id).unwrap().dim == Dim::Nether);
    let p = s.body(id).unwrap().block_pos();
    assert!(p.0 == 7 && (7..9).contains(&p.2), "{p:?}");
    std::mem::drop(s);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn riders_travel_with_their_vehicle() {
    let mut s = server("");
    until(&mut s, |s| s.hold_chunks(O, (0, 0), 1, 1_000_000));
    portal(&mut s, O, (4, -59, 4), 3, 3, true);
    let cart = parse_entity(&mut s, "minecart", [5.5, -59.0, 4.5]);
    let pig = crate::mobs::spawn_mob(&mut s, O, [5.5, -59.0, 4.5], entity::PIG).unwrap();
    crate::mobs::mount(&mut s, pig, cart);
    until(&mut s, |s| s.body(pig).unwrap().dim == Dim::Nether);
    assert_eq!(s.body(cart).unwrap().dim, Dim::Nether);
    assert_eq!((s.body(pig).unwrap().vehicle, &s.body(cart).unwrap().passengers[..]), (Some(cart), &[pig][..]));
}
fn parse_entity(s: &mut Server, kind: &str, pos: Vec3) -> EntityId {
    use gourd_protocol::{Nbt, compound};
    let n = compound! { "id" => format!("minecraft:{kind}"), "Pos" => pos.map(Nbt::from).to_vec() };
    crate::mobs::spawn_nbt(s, O, &n).unwrap()
}

#[test]
fn the_end_and_gateways() {
    let mut s = server("");
    until(&mut s, |s| s.hold_chunks(O, (0, 0), 1, 1_000_000));
    s.set_block(O, (3, -55, 3), state::END_PORTAL);
    let id = drop(&mut s, O, [3.5, -54.0, 3.5]);
    // it waits there while the End is loaded, even though nothing would keep it from falling out
    until(&mut s, |s| s.body(id).unwrap().portal.leaving());
    let at = s.body(id).unwrap().pos;
    until(&mut s, |s| {
        let b = s.body(id).unwrap();
        assert!(b.dim == Dim::End || crate::entity::distance(b.pos, at) < 0.5);
        b.dim == Dim::End
    });
    assert_eq!(s.body(id).unwrap().block_pos(), (100, 50, 0));
    assert_eq!(s.block(Dim::End, (98, 48, 2)), state::OBSIDIAN);
    // a gateway without an exit finds one far away, and the one built there leads back
    until(&mut s, |s| s.hold_chunks(Dim::End, (6, 0), 1, 1_000_000));
    place_gateway(&mut s, Dim::End, (96, 75, 0), None);
    s.body_mut(id).unwrap().portal.cooldown = 0;
    s.body_mut(id).unwrap().pos = [96.5, 75.2, 0.5];
    until(&mut s, |s| s.body(id).unwrap().pos[0] > 500.0);
    let c = s.world(Dim::End).chunk_at((96, 0, 0)).unwrap();
    let gourd_protocol::Nbt::IntArray(exit) = c.block_entities[&(96, 75, 0)].nbt.get("exit_portal").unwrap() else { panic!() };
    let exit = (exit[0], exit[1], exit[2]);
    assert_eq!(s.block(Dim::End, exit), state::END_GATEWAY);
    let b = s.body_mut(id).unwrap();
    b.portal.cooldown = 0;
    b.pos = [exit.0 as f64 + 0.5, exit.1 as f64 + 0.2, exit.2 as f64 + 0.5];
    until(&mut s, |s| s.body(id).unwrap().pos[0] < 200.0);
}

#[test]
fn fast_things_do_not_skip_portals() {
    let mut s = server("");
    until(&mut s, |s| s.hold_chunks(O, (0, 0), 1, 1_000_000));
    s.set_block(O, (3, -50, 3), parse_state("nether_portal[axis=x]").unwrap());
    let mut b = Body::new(entity::ENDER_PEARL, O, [3.5, -48.0, 3.5]);
    assert_eq!(touched(s.world(O), &b), None);
    b.portal.last = Some([3.5, -52.0, 3.5]);
    assert_eq!(touched(s.world(O), &b), Some((Portal::Nether, (3, -50, 3))));
}
