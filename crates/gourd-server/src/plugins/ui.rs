//! Things plugins put on screens and into the world that have to go away with the plugin: boss bars, sidebars, tab names,
//! menus, holograms. Also lightning and fireworks.
use super::{PluginId, text};
use crate::bossbar::{Bar, COLORS};
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::player::Player;
use crate::scoreboard;
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::{component, entity, flag, info, metadata, packet::play_s2c as s2c, state};
use gourd_plugin_types::{BarChange, EntityChange, EntityRef, UiChange};
use gourd_protocol::{ItemStack, Packet, Text};
use gourd_world::Dim;
use std::collections::HashMap;
use uuid::Uuid;

/// Segments of the styles of boss bars.
const SEGMENTS: [u8; 5] = [0, 6, 10, 12, 20];

#[derive(Default)]
pub struct Ui {
    /// Ids in `Server::bossbars`.
    bars: HashMap<(PluginId, u32), Uuid>,
    /// Whose sidebar somebody sees, see `scoreboard.rs`.
    sidebars: HashMap<EntityId, PluginId>,
    tab_names: HashMap<EntityId, (PluginId, Text)>,
    headers: HashMap<EntityId, PluginId>,
    menus: HashMap<EntityId, u64>,
    holograms: HashMap<EntityId, Hologram>,
    /// Entities that vanish by themselves: tick, dimension, id.
    fading: Vec<(u64, Dim, EntityId)>,
}
/// Kept here because the entity itself is lost when its chunk unloads.
struct Hologram {
    plugin: PluginId,
    uuid: Uuid,
    dim: Dim,
    pos: Vec3,
    text: String,
}

// ---- boss bars ----

pub fn change_bar(s: &mut Server, plugin: PluginId, id: u32, c: BarChange) -> Result<(), String> {
    if let BarChange::Create { title } = c {
        super::room(s.plugins.ui.bars.keys().filter(|k| k.0 == plugin).count(), "boss bars")?;
        let bar = s.bossbars.add(Bar::new(text::parse(&title)));
        if let Some(old) = s.plugins.ui.bars.insert((plugin, id), bar) {
            s.bossbars.remove(old);
        }
        return Ok(());
    }
    let account = |r: EntityRef| super::api::player_id(s, r).map(|id| s.players[&id].profile.uuid);
    let account = match &c {
        BarChange::Show(p) | BarChange::Hide(p) => account(*p),
        _ => None,
    };
    // a removed bar ignores everything
    let Some(&uuid) = s.plugins.ui.bars.get(&(plugin, id)) else { return Ok(()) };
    let Some(bar) = s.bossbars.get_mut(uuid) else { return Ok(()) };
    match c {
        BarChange::Create { .. } => {}
        BarChange::Title(t) => bar.look.name = text::parse(&t),
        BarChange::Progress(p) => bar.look.progress = if p.is_finite() { p.clamp(0.0, 1.0) } else { 0.0 },
        BarChange::Color(c) => {
            let i = COLORS.iter().position(|n| *n == c).ok_or_else(|| super::names::unknown("boss bar colour", &c, COLORS.into_iter()))?;
            bar.look.color = i as u8;
        }
        BarChange::Segments(n) => {
            let i = SEGMENTS.iter().position(|s| *s == n).ok_or(format!("a boss bar can have 0, 6, 10, 12 or 20 segments, not {n}"))?;
            bar.look.style = i as u8;
        }
        BarChange::Show(_) => account.into_iter().for_each(|a| bar.show_to(a)),
        BarChange::Hide(_) => account.into_iter().for_each(|a| bar.hide_from(a)),
        BarChange::ShowAll => {
            bar.everyone = true;
            bar.hidden.clear();
        }
        BarChange::HideAll => {
            bar.everyone = false;
            bar.players.clear();
        }
        BarChange::Remove => {
            s.bossbars.remove(uuid);
            s.plugins.ui.bars.remove(&(plugin, id));
        }
    }
    Ok(())
}

// ---- things for one player ----

pub fn change(s: &mut Server, plugin: PluginId, id: EntityId, c: UiChange) {
    let Some(p) = s.players.get(&id) else { return };
    match c {
        UiChange::Message(m) => p.message(text::parse(&m)),
        UiChange::ActionBar(m) => p.send(Packet::new(s2c::SET_ACTION_BAR_TEXT).text(&text::parse(&m))),
        UiChange::Title { title, subtitle, fade_in, stay, fade_out } => {
            let time = |t: u32| t.min(1 << 20) as i32;
            p.send(Packet::new(s2c::SET_TITLES_ANIMATION).i32(time(fade_in)).i32(time(stay)).i32(time(fade_out)));
            p.send(Packet::new(s2c::SET_SUBTITLE_TEXT).text(&text::parse(&subtitle)));
            p.send(Packet::new(s2c::SET_TITLE_TEXT).text(&text::parse(&title)));
        }
        UiChange::ClearTitle => p.send(Packet::new(s2c::CLEAR_TITLES).bool(true)),
        UiChange::Sidebar { title, lines } => {
            scoreboard::set_sidebar(s, id, text::parse(&title), lines.iter().map(|l| text::parse(l)).collect());
            s.plugins.ui.sidebars.insert(id, plugin);
        }
        UiChange::ClearSidebar => {
            s.plugins.ui.sidebars.remove(&id);
            scoreboard::clear_sidebar(s, id);
        }
        UiChange::TabHeader { header, footer } => {
            p.send(Packet::new(s2c::TAB_LIST).text(&text::parse(&header)).text(&text::parse(&footer)));
            s.plugins.ui.headers.insert(id, plugin);
        }
        UiChange::TabName(name) => {
            let name = name.map(|n| text::parse(&n));
            s.broadcast_of(id, tab_name(p, name.as_ref()));
            match name {
                Some(n) => s.plugins.ui.tab_names.insert(id, (plugin, n)),
                None => s.plugins.ui.tab_names.remove(&id),
            };
        }
    }
}
fn tab_name(p: &Player, name: Option<&Text>) -> Packet {
    Packet::new(s2c::PLAYER_INFO_UPDATE).u8(1 << 5).varint(1).uuid(p.profile.uuid).option(name, |p, n| p.text(n))
}

/// Shows a new player what is there for everyone.
pub fn joined(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    s.plugins.ui.tab_names.keys().filter(|o| s.sees(id, **o)).filter_map(|o| s.players.get(o)).for_each(|o| show_tab_name(s, p, o));
}
pub fn show_tab_name(s: &Server, viewer: &Player, of: &Player) {
    if let Some((_, name)) = s.plugins.ui.tab_names.get(&of.body.id) {
        viewer.send(tab_name(of, Some(name)));
    }
}
pub fn left(s: &mut Server, id: EntityId) {
    let ui = &mut s.plugins.ui;
    if let Some(account) = s.players.get(&id).map(|p| p.profile.uuid) {
        ui.bars.values().filter_map(|b| s.bossbars.get_mut(*b).map(|b| b.players.remove(&account))).for_each(drop);
    }
    ui.sidebars.remove(&id);
    ui.tab_names.remove(&id);
    ui.headers.remove(&id);
    ui.menus.remove(&id);
}

// ---- menus ----

pub fn menu_opened(s: &mut Server, player: EntityId, menu: u64) {
    s.plugins.ui.menus.insert(player, menu);
}
pub fn close_menu(s: &mut Server, player: EntityId) {
    s.plugins.ui.menus.remove(&player);
    crate::containers::close(s, player);
}
pub fn menu_closed(s: &mut Server, player: EntityId, menu: u64) {
    if s.plugins.ui.menus.get(&player) == Some(&menu) {
        s.plugins.ui.menus.remove(&player);
    }
}

pub fn close_menus(s: &mut Server, plugin: PluginId) {
    let of = |g: &u64| (*g >> 32) as PluginId == plugin;
    let open: Vec<EntityId> = s.plugins.ui.menus.iter().filter(|(_, m)| of(m)).map(|(p, _)| *p).collect();
    open.into_iter().for_each(|p| close_menu(s, p));
}
/// Removes everything a plugin showed.
pub fn teardown(s: &mut Server, plugin: PluginId) {
    close_menus(s, plugin);
    let ui = &mut s.plugins.ui;
    let players = &s.players;
    let hidden = &s.plugins.hidden;
    ui.bars.extract_if(|k, _| k.0 == plugin).for_each(|(_, b)| drop(s.bossbars.remove(b)));
    let mine = |ps: Vec<EntityId>| ps.into_iter().filter_map(|p| players.get(&p));
    let sidebars: Vec<EntityId> = ui.sidebars.extract_if(|_, p| *p == plugin).map(|x| x.0).collect();
    let names = ui.tab_names.extract_if(|_, n| n.0 == plugin).map(|x| x.0).collect();
    let resets: Vec<_> = mine(names).map(|p| (p.body.id, tab_name(p, None).build())).collect();
    for (of, b) in &resets {
        players.values().filter(|p| hidden.sees(p.body.id, *of)).for_each(|p| p.conn.send_bytes(b.clone()));
    }
    let headers = ui.headers.extract_if(|_, h| *h == plugin).map(|x| x.0).collect();
    let empty = || Packet::new(s2c::TAB_LIST).text(&Text::plain("")).text(&Text::plain(""));
    mine(headers).for_each(|p| p.send(empty()));
    let holograms: Vec<EntityId> = ui.holograms.extract_if(|_, h| h.plugin == plugin).map(|x| x.0).collect();
    sidebars.into_iter().for_each(|p| scoreboard::clear_sidebar(s, p));
    // there may not be another tick
    crate::bossbar::tick(s);
    for id in holograms {
        s.worlds.iter_mut().filter_map(|w| w.entities.get_mut(&id)).for_each(|e| e.removed = true);
    }
}

// ---- holograms ----

fn show_hologram(s: &mut Server, id: Option<EntityId>, h: &Hologram) -> EntityId {
    let mut b = Body::new(entity::TEXT_DISPLAY, h.dim, h.pos);
    b.uuid = h.uuid;
    b.id = id.unwrap_or(b.id);
    b.meta.set(metadata::DISPLAY_DATA_BILLBOARD_RENDER_CONSTRAINTS_ID, |p| p.u8(3)); // turns to the viewer
    b.meta.set(metadata::TEXT_DISPLAY_DATA_TEXT_ID, |p| p.text(&text::parse(&h.text)));
    s.spawn(b, Kind::Other)
}
pub fn new_hologram(s: &mut Server, plugin: PluginId, dim: Dim, pos: Vec3, text: String) -> Result<EntityRef, String> {
    super::room(s.plugins.ui.holograms.values().filter(|h| h.plugin == plugin).count(), "holograms")?;
    let h = Hologram { plugin, uuid: Uuid::new_v4(), dim, pos, text };
    let id = show_hologram(s, None, &h);
    let uuid = h.uuid.as_u128();
    s.plugins.ui.holograms.insert(id, h);
    Ok(EntityRef { id, uuid })
}
/// Where a hologram is, loaded or not.
pub fn hologram(s: &Server, r: EntityRef) -> Option<(Dim, Vec3)> {
    s.plugins.ui.holograms.get(&r.id).filter(|h| h.uuid.as_u128() == r.uuid).map(|h| (h.dim, h.pos))
}
/// Handles changes that must also reach unloaded holograms. False if there is more to do.
pub fn change_hologram(s: &mut Server, r: EntityRef, c: &EntityChange) -> Result<bool, String> {
    if hologram(s, r).is_none() {
        return Ok(false);
    }
    let Some(h) = s.plugins.ui.holograms.get_mut(&r.id) else { return Ok(false) };
    match c {
        EntityChange::Text(t) => {
            h.text.clone_from(t);
            if let Some(b) = s.body_mut(r.id) {
                b.meta.set(metadata::TEXT_DISPLAY_DATA_TEXT_ID, |p| p.text(&text::parse(t)));
            }
            Ok(true)
        }
        EntityChange::Remove => {
            s.plugins.ui.holograms.remove(&r.id);
            Ok(false)
        }
        EntityChange::Teleport(gourd_plugin_types::Place { world, pos, .. }) | EntityChange::Move(world, pos) => {
            (h.dim, h.pos) = (super::api::dim_back(*world), super::api::position(*pos)?);
            Ok(false)
        }
        _ => Ok(false),
    }
}

// ---- lightning and fireworks ----

pub fn lightning(s: &mut Server, dim: Dim, pos: Vec3) {
    let id = s.spawn(Body::new(entity::LIGHTNING_BOLT, dim, pos), Kind::Other); // clients add flash and thunder
    let until = s.tick + 10;
    s.plugins.ui.fading.push((until, dim, id));
    let near = |b: &Body| b.dim == dim && b.id != id && distance(b.pos, pos) <= 4.0;
    let players = s.players.values().map(|p| &p.body);
    let hit: Vec<EntityId> = players.chain(s.world(dim).entities.values().map(|e| &e.body)).filter(|b| near(b)).map(|b| b.id).collect();
    for e in hit {
        crate::survival::hurt(s, e, 5.0, Cause::new(gourd_data::damage_type::LIGHTNING_BOLT));
    }
    let at = block_pos(pos);
    let below = info(s.block(dim, (at.0, at.1 - 1, at.2)));
    if s.world(dim).in_height(at.1) && info(s.block(dim, at)).is(flag::AIR) && below.face_sturdy(1) {
        s.set_block(dim, at, state::FIRE);
    }
}

pub fn firework(s: &mut Server, dim: Dim, pos: Vec3, colors: &[u32], shape: &str, flight: u8) -> Result<(), String> {
    const SHAPES: [&str; 5] = ["ball", "large_ball", "star", "creeper", "burst"];
    let shape = SHAPES.iter().position(|n| *n == shape).ok_or_else(|| super::names::unknown("firework shape", shape, SHAPES.into_iter()))?;
    let colors = if colors.is_empty() { &[0xFFFFFF][..] } else { &colors[..colors.len().min(16)] };
    let mut item = ItemStack::new(gourd_data::item::FIREWORK_ROCKET, 1);
    let explosion = Packet::raw().varint(flight as i32).varint(1).varint(shape as i32);
    let explosion = explosion.list(colors.iter(), |p, c| p.i32(*c as i32 & 0xFF_FFFF)).varint(0).bool(true).bool(true);
    item.set_component(component::FIREWORKS, explosion);
    let mut b = Body::new(entity::FIREWORK_ROCKET, dim, pos);
    b.vel = [0.0, 0.4, 0.0];
    b.meta.set(metadata::FIREWORK_ROCKET_ENTITY_DATA_ID_FIREWORKS_ITEM, |p| p.item(&item));
    let id = s.spawn(b, Kind::Other);
    s.sound(dim, pos, gourd_data::sound::ENTITY_FIREWORK_ROCKET_LAUNCH, 0, 3.0, 1.0, None);
    let until = s.tick + 10 * (flight as u64 + 1) + rand::random::<u64>() % 6;
    s.plugins.ui.fading.push((until, dim, id));
    Ok(())
}

pub fn tick(s: &mut Server) {
    let now = s.tick;
    for (until, dim, id) in std::mem::take(&mut s.plugins.ui.fading) {
        let Some(e) = s.world_mut(dim).entities.get_mut(&id) else { continue };
        let rocket = e.body.kind == entity::FIREWORK_ROCKET;
        if now < until {
            if rocket {
                e.body.vel[1] += 0.04;
                e.body.pos[1] += e.body.vel[1];
            }
            s.plugins.ui.fading.push((until, dim, id));
            continue;
        }
        e.removed = true;
        if rocket {
            s.send_watchers(id, Packet::new(s2c::ENTITY_EVENT).i32(id).u8(17), false);
        }
    }
    if now.is_multiple_of(20) {
        let loaded = |h: &Hologram| s.world(h.dim).loaded(block_pos(h.pos));
        let lost: Vec<EntityId> = s.plugins.ui.holograms.iter().filter(|(id, h)| s.body(**id).is_none() && loaded(h)).map(|h| *h.0).collect();
        for id in lost {
            if let Some(h) = s.plugins.ui.holograms.remove(&id) {
                show_hologram(s, Some(id), &h);
                s.plugins.ui.holograms.insert(id, h);
            }
        }
    }
}
