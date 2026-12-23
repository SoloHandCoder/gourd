//! Things plugins put on screens and into the world that have to go away with the plugin: boss bars, sidebars, tab names,
//! menus, holograms. Also lightning and fireworks.
use super::{PluginId, text};
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::player::Player;
use crate::server::Server;
use crate::survival::Cause;
use gourd_data::{component, entity, flag, info, metadata, packet::play_s2c as s2c, state};
use gourd_plugin_types::{BarChange, EntityChange, EntityRef, UiChange};
use gourd_protocol::{ItemStack, Packet, Text};
use gourd_world::Dim;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Scoreboard objective behind sidebars.
const SIDEBAR: &str = "gourd_sidebar";
const MAX_LINES: usize = 15;

#[derive(Default)]
pub struct Ui {
    bars: HashMap<(PluginId, u32), Bar>,
    sidebars: HashMap<EntityId, Sidebar>,
    tab_names: HashMap<EntityId, (PluginId, Text)>,
    headers: HashMap<EntityId, PluginId>,
    menus: HashMap<EntityId, u64>,
    holograms: HashMap<EntityId, Hologram>,
    /// Entities that vanish by themselves: tick, dimension, id.
    fading: Vec<(u64, Dim, EntityId)>,
}
struct Bar {
    uuid: Uuid,
    title: Text,
    progress: f32,
    color: i32,
    overlay: i32,
    everyone: bool,
    seen: HashSet<EntityId>,
}
struct Sidebar {
    plugin: PluginId,
    title: String,
    lines: Vec<String>,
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

const COLORS: [&str; 7] = ["pink", "blue", "red", "green", "yellow", "purple", "white"];
const SEGMENTS: [u8; 5] = [0, 6, 10, 12, 20];

impl Bar {
    fn packet(&self, operation: i32) -> Packet {
        Packet::new(s2c::BOSS_EVENT).uuid(self.uuid).varint(operation)
    }
    fn add(&self) -> Packet {
        self.packet(0).text(&self.title).f32(self.progress).varint(self.color).varint(self.overlay).u8(0)
    }
    fn send(&self, s: &HashMap<EntityId, Player>, p: Packet) {
        let b = p.build();
        self.seen.iter().filter_map(|i| s.get(i)).for_each(|p| p.conn.send_bytes(b.clone()));
    }
}

pub fn change_bar(s: &mut Server, plugin: PluginId, id: u32, c: BarChange) -> Result<(), String> {
    if let BarChange::Create { title } = c {
        let title = text::parse(&title);
        let bar = Bar { uuid: Uuid::new_v4(), title, progress: 1.0, color: 6, overlay: 0, everyone: false, seen: HashSet::new() };
        s.plugins.ui.bars.insert((plugin, id), bar);
        return Ok(());
    }
    let id_of = |r: EntityRef| super::api::player_id(s, r);
    let player = match &c {
        BarChange::Show(p) | BarChange::Hide(p) => id_of(*p),
        _ => None,
    };
    // a removed bar ignores everything
    let Some(bar) = s.plugins.ui.bars.get_mut(&(plugin, id)) else { return Ok(()) };
    let players = &s.players;
    match c {
        BarChange::Create { .. } => {}
        BarChange::Title(t) => {
            let t = text::parse(&t);
            if t != bar.title {
                bar.title = t;
                bar.send(players, bar.packet(3).text(&bar.title));
            }
        }
        BarChange::Progress(p) => {
            let p = if p.is_finite() { p.clamp(0.0, 1.0) } else { 0.0 };
            if p != bar.progress {
                bar.progress = p;
                bar.send(players, bar.packet(2).f32(p));
            }
        }
        BarChange::Color(c) => {
            let i = COLORS.iter().position(|n| *n == c).ok_or_else(|| super::names::unknown("boss bar colour", &c, COLORS.into_iter()))?;
            bar.color = i as i32;
            bar.send(players, bar.packet(4).varint(bar.color).varint(bar.overlay));
        }
        BarChange::Segments(n) => {
            let i = SEGMENTS.iter().position(|s| *s == n).ok_or(format!("a boss bar can have 0, 6, 10, 12 or 20 segments, not {n}"))?;
            bar.overlay = i as i32;
            bar.send(players, bar.packet(4).varint(bar.color).varint(bar.overlay));
        }
        BarChange::Show(_) => {
            if let Some(p) = player
                && bar.seen.insert(p)
            {
                players[&p].send(bar.add());
            }
        }
        BarChange::Hide(_) => {
            if let Some(p) = player
                && bar.seen.remove(&p)
            {
                players[&p].send(bar.packet(1));
            }
        }
        BarChange::ShowAll => {
            bar.everyone = true;
            let new: Vec<EntityId> = players.keys().filter(|p| !bar.seen.contains(p)).copied().collect();
            new.iter().for_each(|p| players[p].send(bar.add()));
            bar.seen.extend(new);
        }
        BarChange::HideAll => {
            bar.everyone = false;
            bar.send(players, bar.packet(1));
            bar.seen.clear();
        }
        BarChange::Remove => {
            bar.send(players, bar.packet(1));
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
        UiChange::Sidebar { title, mut lines } => {
            lines.truncate(MAX_LINES);
            let new = Sidebar { plugin, title, lines };
            update_sidebar(p, s.plugins.ui.sidebars.get(&id), &new);
            s.plugins.ui.sidebars.insert(id, new);
        }
        UiChange::ClearSidebar => {
            if s.plugins.ui.sidebars.remove(&id).is_some() {
                p.send(Packet::new(s2c::SET_OBJECTIVE).string(SIDEBAR).u8(1));
            }
        }
        UiChange::TabHeader { header, footer } => {
            p.send(Packet::new(s2c::TAB_LIST).text(&text::parse(&header)).text(&text::parse(&footer)));
            s.plugins.ui.headers.insert(id, plugin);
        }
        UiChange::TabName(name) => {
            let name = name.map(|n| text::parse(&n));
            s.broadcast(tab_name(p, name.as_ref()));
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

/// Sends only what changed, so the client doesn't flicker.
fn update_sidebar(p: &Player, old: Option<&Sidebar>, new: &Sidebar) {
    // render type integer, numbers hidden
    let objective =
        |method: u8| Packet::new(s2c::SET_OBJECTIVE).string(SIDEBAR).u8(method).text(&text::parse(&new.title)).varint(0).bool(true).varint(0);
    match old {
        None => {
            p.send(objective(0));
            p.send(Packet::new(s2c::SET_DISPLAY_OBJECTIVE).varint(1).string(SIDEBAR));
        }
        Some(o) if o.title != new.title => p.send(objective(2)),
        _ => {}
    }
    let old = old.map_or(&[][..], |o| &o.lines);
    // Line i has the fixed score 100 - i, so lines keep their order when others come and go.
    for (i, l) in new.lines.iter().enumerate().filter(|(i, l)| old.get(*i) != Some(l)) {
        let k = Packet::new(s2c::SET_SCORE).string(&format!("line{i}")).string(SIDEBAR).varint(100 - i as i32);
        p.send(k.bool(true).text(&text::parse(l)).bool(false));
    }
    for i in new.lines.len()..old.len() {
        p.send(Packet::new(s2c::RESET_SCORE).string(&format!("line{i}")).bool(true).string(SIDEBAR));
    }
}

/// Shows a new player what is there for everyone.
pub fn joined(s: &mut Server, id: EntityId) {
    let Some(p) = s.players.get(&id) else { return };
    for (other, (_, name)) in &s.plugins.ui.tab_names {
        if let Some(o) = s.players.get(other) {
            p.send(tab_name(o, Some(name)));
        }
    }
    for b in s.plugins.ui.bars.values_mut().filter(|b| b.everyone) {
        b.seen.insert(id);
        p.send(b.add());
    }
}
pub fn left(s: &mut Server, id: EntityId) {
    let ui = &mut s.plugins.ui;
    ui.bars.values_mut().for_each(|b| {
        b.seen.remove(&id);
    });
    ui.sidebars.remove(&id);
    ui.tab_names.remove(&id);
    ui.headers.remove(&id);
    ui.menus.remove(&id);
}

// ---- menus ----

pub fn menu_opened(s: &mut Server, _plugin: PluginId, player: EntityId, menu: u64) {
    s.plugins.ui.menus.insert(player, menu);
}
pub fn close_menu(s: &mut Server, player: EntityId) {
    s.plugins.ui.menus.remove(&player);
    crate::containers::close(s, player);
    if let Some(p) = s.players.get(&player) {
        // whatever is open, by its window id; the client closes any
        p.send(Packet::new(s2c::CONTAINER_CLOSE).varint(0));
    }
}

/// Removes everything a plugin showed.
pub fn teardown(s: &mut Server, plugin: PluginId) {
    let of = |g: &u64| (*g >> 32) as PluginId == plugin;
    let open: Vec<EntityId> = s.plugins.ui.menus.iter().filter(|(_, m)| of(m)).map(|(p, _)| *p).collect();
    open.into_iter().for_each(|p| close_menu(s, p));
    let ui = &mut s.plugins.ui;
    let players = &s.players;
    ui.bars.retain(|k, b| {
        if k.0 == plugin {
            b.send(players, b.packet(1));
        }
        k.0 != plugin
    });
    let mine = |ps: Vec<EntityId>| ps.into_iter().filter_map(|p| players.get(&p));
    let bars = ui.sidebars.extract_if(|_, b| b.plugin == plugin).map(|x| x.0).collect();
    mine(bars).for_each(|p| p.send(Packet::new(s2c::SET_OBJECTIVE).string(SIDEBAR).u8(1)));
    let names = ui.tab_names.extract_if(|_, n| n.0 == plugin).map(|x| x.0).collect();
    let resets: Vec<_> = mine(names).map(|p| tab_name(p, None).build()).collect();
    resets.iter().for_each(|b| players.values().for_each(|p| p.conn.send_bytes(b.clone())));
    let headers = ui.headers.extract_if(|_, h| *h == plugin).map(|x| x.0).collect();
    let empty = || Packet::new(s2c::TAB_LIST).text(&Text::plain("")).text(&Text::plain(""));
    mine(headers).for_each(|p| p.send(empty()));
    let holograms: Vec<EntityId> = ui.holograms.extract_if(|_, h| h.plugin == plugin).map(|x| x.0).collect();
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
pub fn new_hologram(s: &mut Server, plugin: PluginId, dim: Dim, pos: Vec3, text: String) -> EntityRef {
    let h = Hologram { plugin, uuid: Uuid::new_v4(), dim, pos, text };
    let id = show_hologram(s, None, &h);
    let uuid = h.uuid.as_u128();
    s.plugins.ui.holograms.insert(id, h);
    EntityRef { id, uuid }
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
    if now % 20 == 0 {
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
