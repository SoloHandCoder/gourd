//! Answers what plugins ask for. Every number and name in a request is checked here: plugins make mistakes.
use super::workers::Job;
use super::{CallError, PluginId, Plugins, connections, item, names, text, ui};
use crate::commands::Source;
use crate::containers::Holds;
use crate::entity::{Body, EntityId, Kind, Vec3, block_pos, distance};
use crate::player::{GameMode, Player};
use crate::server::Server;
use crate::survival::{self, Cause};
use gourd_data::{State, flag, info, metadata, packet::play_s2c as s2c};
use gourd_plugin_types::{self as types, *};
use gourd_protocol::{ItemStack, Nbt, Packet};
use gourd_world::Dim;
use serde::Serialize;

type Answer = Result<Vec<u8>, String>;
/// Chunks one fill may load, or make if nobody was there yet.
const LOAD_LIMIT: usize = 400;
/// Blocks one fill may touch.
const FILL_LIMIT: i64 = 500_000;

fn ok<T: Serialize>(v: T) -> Answer {
    Ok(encode(&Ok::<T, String>(v)))
}

pub fn dim(d: Dim) -> types::Dim {
    [types::Dim::Overworld, types::Dim::TheNether, types::Dim::TheEnd][d as usize]
}
pub fn dim_back(d: types::Dim) -> Dim {
    Dim::ALL[d as usize]
}
fn body_ref(b: &Body) -> EntityRef {
    EntityRef { id: b.id, uuid: b.uuid.as_u128() }
}
pub fn entity_ref(s: &Server, id: EntityId) -> Option<EntityRef> {
    s.body(id).map(body_ref)
}
/// The player a reference means, also after they left and came back.
pub fn player_id(s: &Server, r: EntityRef) -> Option<EntityId> {
    let same = |p: &&Player| p.body.uuid.as_u128() == r.uuid;
    s.players.get(&r.id).filter(same).or_else(|| s.players.values().find(same)).map(|p| p.body.id)
}
fn find(s: &Server, r: EntityRef) -> Option<EntityId> {
    if s.body(r.id).is_some_and(|b| b.uuid.as_u128() == r.uuid) {
        return Some(r.id);
    }
    let all = || s.worlds.iter().flat_map(|w| w.entities.values());
    player_id(s, r).or_else(|| all().find(|e| e.body.uuid.as_u128() == r.uuid).map(|e| e.body.id))
}
/// A point inside the world, or an error.
pub fn position(p: Pos) -> Result<Vec3, String> {
    let v = [p.x, p.y, p.z];
    if v.iter().all(|c| c.is_finite() && c.abs() < 3.0e7) { Ok(v) } else { Err(format!("{p} is not a place in the world")) }
}
fn velocity(p: Pos) -> Result<Vec3, String> {
    let v = [p.x, p.y, p.z];
    if v.iter().all(|c| c.is_finite()) { Ok(v.map(|c| c.clamp(-20.0, 20.0))) } else { Err("a velocity must be made of normal numbers".into()) }
}
fn number(v: f32) -> Result<f32, String> {
    if v.is_finite() { Ok(v) } else { Err(format!("{v} is not a normal number")) }
}
/// Loads the chunk of a block if it has to.
fn block_at(s: &mut Server, d: types::Dim, p: types::BlockPos) -> Result<(Dim, gourd_world::BlockPos), String> {
    let (d, v) = (dim_back(d), position(p.into())?);
    let p = block_pos(v);
    s.load_chunk_now(d, (p.0 >> 4, p.2 >> 4));
    Ok((d, p))
}

/// A point with the chunks around it loaded, so that what happens there finds blocks.
fn place_at(s: &mut Server, d: types::Dim, p: Pos, reach: i32) -> Result<(Dim, Vec3), String> {
    let (d, p) = (dim_back(d), position(p)?);
    let (x, _, z) = block_pos(p);
    for cx in (x - reach) >> 4..=(x + reach) >> 4 {
        for cz in (z - reach) >> 4..=(z + reach) >> 4 {
            s.load_chunk_now(d, (cx, cz));
        }
    }
    Ok((d, p))
}

pub fn has_permission(s: &Server, player: EntityId, permission: &str) -> bool {
    s.players.get(&player).is_some_and(|p| p.op_level > 0 || s.plugins.permissions.has(&p.profile.name, permission))
}

pub fn answer(s: &mut Server, plugin: PluginId, r: Request) -> Answer {
    match r {
        Request::Log(level, m) => {
            log(s.plugins.slot(plugin).map_or("", |p| &p.info.name), level, &m);
            ok(())
        }
        Request::Subscribe(kind) => {
            if let Some(p) = s.plugins.slot(plugin) {
                p.subscribed.insert(kind);
            }
            s.plugins.refresh_listeners();
            ok(())
        }
        Request::RegisterCommand(id, spec) => super::register_command(s, plugin, id, spec).and_then(ok),
        Request::RegisterService(name) => {
            if let Some(p) = s.plugins.slot(plugin) {
                super::room(p.services.len(), "services")?;
                p.services.push(name);
            }
            ok(())
        }
        Request::Timer { id, delay, period } => super::set_timer(s, plugin, id, delay, period).and_then(ok),
        Request::CancelTimer(id) => {
            super::cancel_timer(s, plugin, id);
            ok(())
        }

        r @ (Request::CheckName(..)
        | Request::Names(_)
        | Request::StateName(_)
        | Request::ParseState(_)
        | Request::StateMatches(..)
        | Request::ItemMatches(..)
        | Request::Now) => facts(r).unwrap_or_else(|| ok(())),

        Request::Broadcast(m) => {
            s.broadcast_message(text::parse(&m));
            ok(())
        }
        Request::Players => {
            let mut list: Vec<_> = s.players.values().map(|p| body_ref(&p.body)).collect();
            list.sort_by_key(|e| e.id); // in order of joining
            ok(list)
        }
        Request::FindPlayer(name) => ok(s.player_by_name(&name).and_then(|id| entity_ref(s, id))),
        Request::PlayerName(uuid) => ok(s.plugins.names.get(&uuid).cloned()),
        Request::RunCommand(who, line) => {
            let source = match who {
                Some(p) => match player_id(s, p) {
                    Some(id) => Source::Player(id),
                    None => return ok(()),
                },
                None => Source::Console,
            };
            crate::commands::run(s, source, line.trim().trim_start_matches('/'));
            ok(())
        }
        Request::Time => ok(s.day_time),
        Request::SetTime(t) => {
            s.day_time = t.min(i64::MAX as u64 / 2);
            s.broadcast(s.time_packet());
            ok(())
        }
        Request::SetWeather(w) => {
            if !["clear", "rain", "thunder"].contains(&w.as_str()) {
                return Err(format!("\"{w}\" is not a weather, use \"clear\", \"rain\" or \"thunder\""));
            }
            crate::commands::run(s, Source::Console, &format!("weather {w}"));
            ok(())
        }
        Request::Weather => ok(match (s.weather.rain, s.weather.thunder) {
            (true, true) => "thunder",
            (true, false) => "rain",
            _ => "clear",
        }),
        Request::HarmCause => ok(s.plugins.harm.as_ref().map_or("", |h| h.cause)),
        Request::DeathMessage => ok(s.plugins.harm.as_ref().and_then(|h| h.message.as_ref()).map(|m| text::to_legacy(&m.to_nbt()))),
        Request::SetDeathMessage(m) => {
            if let Some(h) = &mut s.plugins.harm {
                h.message = m.map(|m| text::parse(&m));
            }
            ok(())
        }
        Request::SetDeathDrops(d) => {
            if let Some(h) = &mut s.plugins.harm {
                h.drops = d;
            }
            ok(())
        }
        Request::Tick => ok(s.tick),
        Request::OnlineMode => ok(s.config.online_mode),
        Request::Performance => {
            let (memory, free_memory, total_memory) = crate::memory::now();
            ok(types::Performance { tps: s.timing.tps(), mspt: s.timing.mean_ms(), memory, free_memory, total_memory })
        }
        Request::LauncherTab(id, title) => super::launcher::add(s, plugin, id, title).and_then(ok),
        Request::SpawnPoint => {
            let (x, y, z) = s.spawn;
            ok(Place { pos: types::BlockPos::new(x, y, z).into(), ..Default::default() })
        }

        Request::Entity(e) => ok(entity_info(s, e)),
        Request::Player(e) => ok(player_id(s, e).map(|id| player_info(&s.players[&id])).unwrap_or_default()),
        Request::Effects(e) => {
            let all = find(s, e).and_then(|id| s.body(id)).map(|b| &b.living.effects);
            ok(all.into_iter().flatten().map(|e| (gourd_data::name_of("mob_effect", e.id), e.level, e.ticks)).collect::<Vec<_>>())
        }
        Request::Exists(e) => ok(find(s, e).is_some_and(|id| !is_removed(s, id)) || ui::hologram(s, e).is_some()),
        Request::ChangeEntity(e, c) => {
            if ui::change_hologram(s, e, &c)? {
                return ok(());
            }
            match find(s, e) {
                Some(id) => change_entity(s, id, c).and_then(ok),
                None => ok(()),
            }
        }
        Request::ChangePlayer(e, c) => match player_id(s, e) {
            Some(id) => change_player(s, id, c).and_then(ok),
            None => ok(()),
        },
        Request::Ui(e, c) => {
            if let Some(id) = player_id(s, e) {
                ui::change(s, plugin, id, c);
            }
            ok(())
        }
        Request::HasPermission(e, p) => ok(player_id(s, e).is_some_and(|id| has_permission(s, id, &p))),

        Request::Inventory(e) => {
            let Some(id) = player_id(s, e) else { return ok(Vec::<(Slot, ItemData)>::new()) };
            let slots = &s.players[&id].inventory.slots;
            let all = (36..45).chain(9..36).chain(5..9).chain([45]);
            ok(all.filter(|i| !slots[*i].is_empty()).map(|i| (slot_name(i), item::to_data(&slots[i]))).collect::<Vec<_>>())
        }
        Request::GetSlot(e, slot) => {
            let Some(p) = player_id(s, e).map(|id| &s.players[&id]) else { return ok(ItemData::default()) };
            ok(item::to_data(&p.inventory.slots[slot_index(p, slot)?]))
        }
        Request::SetSlot(e, slot, i) => {
            let i = item::from_data(&i)?;
            if let Some(id) = player_id(s, e) {
                let n = slot_index(&s.players[&id], slot)?;
                s.set_slot(id, n, i);
            }
            ok(())
        }
        Request::Give(e, i) => {
            let i = item::from_data(&i)?;
            if let Some(id) = player_id(s, e).filter(|_| !i.is_empty()) {
                s.give(id, i);
            }
            ok(())
        }
        Request::ClearInventory(e) => {
            if let Some(id) = player_id(s, e) {
                if let Some(p) = s.players.get_mut(&id) {
                    p.inventory.slots.fill(ItemStack::EMPTY);
                    p.inventory.cursor = ItemStack::EMPTY;
                }
                s.send_inventory(id);
            }
            ok(())
        }

        Request::Bar(id, c) => ui::change_bar(s, plugin, id, c).and_then(ok),
        Request::OpenMenu { player, id, title, rows, items } => {
            let items = items.iter().map(item::from_data).collect::<Result<Vec<_>, _>>()?;
            if let Some(p) = player_id(s, player) {
                let menu = Plugins::global_id(plugin, id);
                crate::containers::open_custom(s, p, text::parse(&title), rows.clamp(1, 6), items, menu);
                ui::menu_opened(s, p, menu);
            }
            ok(())
        }
        Request::SetMenuSlot(player, slot, i) => {
            let i = item::from_data(&i)?;
            if let Some(p) = player_id(s, player) {
                crate::containers::set_custom_slot(s, p, slot as usize, i);
            }
            ok(())
        }
        Request::CloseMenu(player) => {
            if let Some(p) = player_id(s, player) {
                ui::close_menu(s, p);
            }
            ok(())
        }

        Request::GetBlock(d, p) => {
            let (d, p) = block_at(s, d, p)?;
            ok(s.block(d, p))
        }
        Request::SetBlock(d, p, state) => {
            let state = names::state(&state)?;
            let (d, p) = block_at(s, d, p)?;
            s.set_block(d, p, state);
            ok(())
        }
        Request::BreakBlock(d, p, drops) => {
            let (d, p) = block_at(s, d, p)?;
            let state = s.block(d, p);
            if !info(state).is(flag::AIR) {
                if drops {
                    crate::loot::drop_block(s, d, p, state);
                }
                s.set_block(d, p, 0);
                s.level_event(d, p, 2001, state as i32, None);
            }
            ok(())
        }
        Request::Fill(d, a, b, state, only) => fill(s, dim_back(d), a, b, &state, only.as_deref()).and_then(ok),
        Request::Spawn(d, p, kind) => {
            let (d, p) = (dim_back(d), position(p)?);
            let kind = names::id(NameKind::Entity, &kind)?;
            if [gourd_data::entity::PLAYER, gourd_data::entity::FISHING_BOBBER].contains(&kind) {
                return Err("players and fishing hooks can't be spawned".into());
            }
            let b = block_pos(p);
            s.load_chunk_now(d, (b.0 >> 4, b.2 >> 4));
            // boats, minecarts, TNT and so on are no mobs
            let id = crate::mobs::spawn_mob(s, d, p, kind).or_else(|| {
                let name = format!("minecraft:{}", gourd_data::entity_type(kind).name);
                crate::mobs::spawn_nbt(s, d, &gourd_protocol::compound! { "id" => name, "Pos" => p.map(Nbt::Double).to_vec() })
            });
            let id = id.ok_or("it could not be spawned here")?;
            ok(entity_ref(s, id).filter(|_| !is_removed(s, id)).ok_or("another plugin stopped it from spawning")?)
        }
        Request::DropItem(d, p, i) => {
            let i = item::from_data(&i)?;
            let (d, p) = place_at(s, d, p, 0)?;
            let id = s.drop_item(d, p, [0.0, 0.2, 0.0], i, 10).ok_or("there is no item to drop")?;
            ok(entity_ref(s, id).ok_or("gone")?)
        }
        Request::Hologram(d, p, t) => {
            let (d, p) = place_at(s, d, p, 0)?;
            ok(ui::new_hologram(s, plugin, d, p, t)?)
        }
        Request::Shoot { owner, kind, world, pos, velocity: v, damage } => {
            let kind = names::id(NameKind::Entity, &kind)?;
            let owner = owner.and_then(|o| find(s, o));
            let (d, p) = place_at(s, world, pos, 0)?;
            let id = crate::combat::shoot(s, owner, kind, d, p, velocity(v)?, number(damage)?);
            ok(id.and_then(|id| entity_ref(s, id)).ok_or("this can't be shot")?)
        }
        Request::Lightning(d, p) => {
            let (d, p) = place_at(s, d, p, 4)?;
            ui::lightning(s, d, p);
            ok(())
        }
        Request::Firework { world, pos, colors, shape, flight } => {
            let (d, p) = place_at(s, world, pos, 0)?;
            ui::firework(s, d, p, &colors, &shape, flight.min(5)).and_then(ok)
        }
        Request::Explode { world, pos, power, fire, source } => {
            let source = source.and_then(|e| find(s, e));
            let power = number(power)?.clamp(0.0, 50.0);
            let (d, p) = place_at(s, world, pos, (power * 2.0) as i32)?;
            crate::combat::explode(s, d, p, power, fire, source);
            ok(())
        }
        Request::Particle(to, d, p, what) => {
            let packet = particles(position(p)?, &what)?;
            match to {
                Audience::Player(e) => {
                    if let Some(id) = player_id(s, e) {
                        s.players[&id].send(packet);
                    }
                }
                Audience::Near(..) => s.broadcast_near(dim_back(d), position(p)?, 64.0, packet, None),
                Audience::Everyone => s.broadcast(packet),
            }
            ok(())
        }
        Request::Sound { to, name, volume, pitch } => {
            let id = names::id(NameKind::Sound, &name)?;
            let (volume, pitch) = (number(volume)?.clamp(0.0, 100.0), number(pitch)?.clamp(0.0, 2.0));
            match to {
                Audience::Near(d, p) => s.sound(dim_back(d), position(p)?, id, 0, volume, pitch, None),
                Audience::Player(e) => player_id(s, e).into_iter().for_each(|p| sound_for(&s.players[&p], id, volume, pitch)),
                Audience::Everyone => s.players.values().for_each(|p| sound_for(p, id, volume, pitch)),
            }
            ok(())
        }
        Request::Nearby(d, p, r) => {
            let (d, p) = (dim_back(d), position(p)?);
            let bodies = s.players.values().map(|p| &p.body).chain(s.world(d).entities.values().filter(|e| !e.removed).map(|e| &e.body));
            let mut near: Vec<(f64, EntityRef)> =
                bodies.filter(|b| b.dim == d).map(|b| (distance(b.pos, p), body_ref(b))).filter(|b| b.0 <= r).collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            ok(near.into_iter().map(|n| n.1).collect::<Vec<_>>())
        }
        Request::Raycast { world, from, direction, distance, entities, ignore } => {
            let (d, from, dir) = (dim_back(world), position(from)?, position(direction.normalize())?);
            let ignore = ignore.and_then(|e| find(s, e));
            ok(raycast(s, d, from, dir, if distance.is_finite() { distance.clamp(0.0, 256.0) } else { 256.0 }, entities, ignore))
        }
        Request::Biome(d, p) => {
            let (d, p) = block_at(s, d, p)?;
            let id = s.world(d).chunk_at(p).map_or(0, |c| c.biome(p.0, p.1.clamp(d.min_y(), d.min_y() + d.height() - 1), p.2));
            ok(gourd_data::name_of("worldgen/biome", id))
        }
        Request::Surface(d, x, z) => {
            let (d, p) = block_at(s, d, types::BlockPos::new(x, 0, z))?;
            ok(s.world(d).chunk_at(p).map_or(0, |c| c.surface(x, z)))
        }
        Request::Light(d, p) => {
            let (d, p) = block_at(s, d, p)?;
            ok(s.world(d).chunk_at(p).map_or((0, 0), |c| c.light(p.0, p.1, p.2)))
        }

        Request::Load(player, key) => ok(s.plugins.slot(plugin).and_then(|p| p.store.get(player, &key))),
        Request::Save(player, key, json) => {
            let player = player.map(|p| (p, s.plugins.names.get(&p).cloned().unwrap_or_default()));
            let slot = s.plugins.slot(plugin).ok_or("unloaded")?;
            slot.store.set(player, key, json.as_deref())?;
            ok(())
        }
        Request::LoadAll(key) => ok(s.plugins.slot(plugin).map(|p| p.store.all_players(&key)).unwrap_or_default()),
        Request::Config(defaults, docs) => {
            let slot = s.plugins.slot(plugin).ok_or("unloaded")?;
            ok(slot.store.config(&defaults, &docs).map_err(|e| format!("{e:#}; using the defaults"))?)
        }

        Request::Emit(name, json) => {
            let from = s.plugins.slot(plugin).map_or(String::new(), |p| p.info.name.clone());
            let others: Vec<PluginId> = s.plugins.list.iter().map(|p| p.id).filter(|id| *id != plugin).collect();
            let call = encode(&Call::Message { from, name, json });
            others.into_iter().for_each(|id| super::notify(s, id, call.clone()));
            ok(())
        }
        Request::CallService(name, json) => {
            let owner = s.plugins.list.iter().find(|p| p.services.contains(&name)).map(|p| p.id);
            let Some(owner) = owner else {
                let all = s.plugins.list.iter().flat_map(|p| p.services.iter().map(String::as_str));
                return Err(names::unknown("service", &name, all));
            };
            match super::call_and_drain(s, owner, &encode(&Call::Service { name: name.clone(), json })) {
                Ok(out) => ok(decode::<Result<String, String>>(&out)??),
                Err(CallError::Busy) => Err(format!("the plugin with the service {name} is busy with something that led to this call")),
                Err(CallError::Off) => Err(format!("the plugin with the service {name} crashed")),
            }
        }

        Request::Unsubscribe(kind) => {
            if let Some(p) = s.plugins.slot(plugin) {
                p.subscribed.remove(&kind);
            }
            s.plugins.refresh_listeners();
            ok(())
        }
        Request::UnregisterCommand(name) => {
            super::unregister_command(s, plugin, &name);
            ok(())
        }
        Request::CommandAlias { name, alias } => super::alias_command(s, plugin, &name, alias).and_then(ok),
        Request::Permits(wanted) => ok(s.plugins.slot(plugin).map(|p| p.shared.check(&wanted)).unwrap_or_default()),
        Request::OpenChannel(c) => connections::open_channel(s, plugin, c).and_then(ok),
        Request::CloseChannel(c) => {
            connections::close_channel(s, plugin, &c);
            ok(())
        }
        Request::SendPayload(to, channel, data) => match player_id(s, to) {
            Some(id) => connections::send_payload(s, id, &channel, &data).and_then(ok),
            None => ok(()),
        },
        Request::PlayerChannels(e) => ok(player_id(s, e).map(|id| s.players[&id].info.channels.clone()).unwrap_or_default()),
        Request::PlayerBrand(e) => ok(player_id(s, e).map(|id| s.players[&id].info.brand.clone()).unwrap_or_default()),
        Request::Spectating(e) => {
            let target = player_id(s, e).and_then(|id| s.players[&id].viewer.camera());
            ok(target.and_then(|t| s.body(t)).map(body_ref))
        }
        Request::WatchConnecting => {
            if let Some(p) = s.plugins.slot(plugin) {
                p.watches = true;
            }
            connections::refresh(s);
            ok(())
        }
        Request::Connecting(id, c) => connections::change_connecting(s, plugin, id, c).and_then(ok),
        Request::Container(c) => {
            let Some(c) = container(s, c)? else { return ok(None::<Vec<ItemData>>) };
            ok(Some(c.items(s).iter().map(item::to_data).collect::<Vec<_>>()))
        }
        Request::SetContainerSlot(c, slot, i) => {
            let i = stack(&i)?;
            let c = container(s, c)?.ok_or("there is no container")?;
            let size = c.size(s);
            if slot as usize >= size {
                return Err(format!("there is no slot {slot}, this container has the slots 0 to {}", size.saturating_sub(1)));
            }
            c.set(s, slot as usize, i);
            ok(())
        }
        Request::AddToContainer(c, i) => {
            let mut i = item::from_data(&i)?;
            let Some(c) = container(s, c)? else { return ok(item::to_data(&i)) };
            let (items, max) = (c.items(s), i.max_stack());
            // first onto what is there, then into empty slots
            for onto in [true, false] {
                for (n, old) in items.iter().enumerate() {
                    let fits = if onto { !old.is_empty() && old.id == i.id && old.components == i.components } else { old.is_empty() };
                    let room = if onto { max - old.count } else { max };
                    if i.is_empty() || !fits || room <= 0 {
                        continue;
                    }
                    let part = i.take(room);
                    c.set(s, n, ItemStack { count: part.count + if onto { old.count } else { 0 }, ..part });
                }
            }
            ok(item::to_data(&i))
        }
        Request::OpenedContainer(e) => {
            let m = player_id(s, e).and_then(|id| s.players[&id].menu.as_ref());
            ok(m.and_then(|m| match m.holds() {
                Holds::Blocks(at) => Some(ContainerRef::Block(dim(m.dim), at.into())),
                Holds::Ender => Some(ContainerRef::Ender(e)),
                Holds::Cargo(id) => entity_ref(s, id).map(ContainerRef::Entity),
                Holds::Nothing => None,
            }))
        }
        Request::ShowContainer(e, c) => {
            let (Some(id), Some(c)) = (player_id(s, e), container(s, c)?) else { return ok(()) };
            match c {
                Store::Ender(owner) if owner != id => return Err("a player can only look into their own ender chest".into()),
                Store::Ender(_) => crate::containers::open_ender(s, id),
                Store::Cargo(e) => crate::cargo::show(s, id, e),
                Store::Blocks(d, slots) => {
                    let at = slots.first().ok_or("there is no container")?.0;
                    if !crate::containers::open_remote(s, id, d, at) {
                        return Err("this block has no window with items in it".into());
                    }
                }
            }
            ok(())
        }
        Request::Sign(d, p, front) => {
            let (d, p) = block_at(s, d, p)?;
            ok(crate::blocks::signs::read(s, d, p, front).map(|w| SignData {
                lines: w.lines.iter().map(text::to_legacy).collect(),
                color: w.color,
                glowing: w.glowing,
                waxed: w.waxed,
            }))
        }
        Request::SetSign(d, p, front, new) => {
            let (d, p) = block_at(s, d, p)?;
            if new.lines.len() > 4 {
                return Err(format!("a sign has 4 lines, not {}", new.lines.len()));
            }
            if !DYES.contains(&new.color.as_str()) {
                return Err(names::unknown("dye colour", &new.color, DYES.into_iter()));
            }
            let old = crate::blocks::signs::read(s, d, p, front).ok_or("there is no sign")?.lines;
            // what a plugin only read stays as it is, a player may have typed a `&` there
            let line = |(l, old): (&String, &Nbt)| if text::to_legacy(old) == *l { old.clone() } else { text::parse(l).to_nbt() };
            let mut lines: Vec<_> = new.lines.iter().zip(&old).map(line).collect();
            lines.resize_with(4, || Nbt::from(String::new()));
            let w = crate::blocks::signs::Writing { lines, color: new.color, glowing: new.glowing, waxed: new.waxed };
            if crate::blocks::signs::write(s, d, p, front, w) { ok(()) } else { Err("there is no sign".into()) }
        }
        Request::EditSign(e, p, front) => {
            let Some(id) = player_id(s, e) else { return ok(()) };
            let d = s.players[&id].body.dim;
            let (d, p) = block_at(s, dim(d), p)?;
            if distance(s.players[&id].body.pos, crate::blocks::center(p)) >= 16.0 {
                return Err("the player is too far away from this sign".into());
            }
            crate::blocks::signs::open(s, id, d, p, front);
            ok(())
        }
        Request::HidePlayer { player, from, hide } => {
            let viewer = from.map(|f| player_id(s, f));
            if let (Some(who), Some(viewer)) = (player_id(s, player), viewer.map_or(Some(None), |v| v.map(Some))) {
                super::hidden::change(s, plugin, who, viewer, hide);
            }
            ok(())
        }
        Request::CanSee(viewer, who) => ok(match (player_id(s, viewer), player_id(s, who)) {
            (Some(viewer), Some(who)) => s.sees(viewer, who),
            _ => true,
        }),
        Request::WatchSuggestions(id, name) => super::watch_suggestions(s, plugin, id, &name).and_then(ok),
        Request::BlockDrops => ok(drops(s).iter().map(item::to_data).collect::<Vec<_>>()),
        Request::SetBlockDrops(list) => {
            let list = list.iter().map(item::from_data).collect::<Result<Vec<_>, _>>()?;
            if let Some(b) = &mut s.plugins.breaking {
                b.drops = Some(split(list));
            }
            ok(())
        }
        Request::BlockXp => {
            let Some((player, state)) = s.plugins.breaking.as_ref().map(|b| (b.player, b.state)) else { return ok(0) };
            let rolled = crate::loot::player_xp(s, player, state);
            ok(s.plugins.breaking.as_mut().map_or(0, |b| *b.xp.get_or_insert(rolled)))
        }
        Request::SetBlockXp(n) => {
            if let Some(b) = &mut s.plugins.breaking {
                b.xp = Some(n.clamp(0, 1_000_000));
            }
            ok(())
        }
        Request::PlayedBefore(e) => ok(player_id(s, e).is_some_and(|id| s.players[&id].returned)),
        Request::DeathItems => {
            let Some((id, cause)) = s.plugins.harm.as_ref().and_then(|h| h.victim) else { return ok(Vec::<ItemData>::new()) };
            let items = s.plugins.harm.as_ref().and_then(|h| h.items.clone()).unwrap_or_else(|| match s.players.get(&id) {
                Some(p) => p.inventory.slots[1..].iter().chain([&p.inventory.cursor]).filter(|i| !i.is_empty()).cloned().collect(),
                None => crate::mobs::loot(s, id, cause),
            });
            let list: Vec<_> = items.iter().map(item::to_data).collect();
            if let Some(h) = &mut s.plugins.harm {
                h.items = Some(items);
            }
            ok(list)
        }
        Request::SetDeathItems(list) => {
            let list = list.iter().map(item::from_data).collect::<Result<Vec<_>, _>>()?;
            if let Some(h) = &mut s.plugins.harm {
                h.items = Some(split(list));
            }
            ok(())
        }
        Request::LootOf(d, p, tool) => {
            let (d, p) = block_at(s, d, p)?;
            let (state, tool) = (s.block(d, p), item::from_data(&tool)?);
            ok(crate::loot::with_tool(s, d, p, state, &tool).iter().map(item::to_data).collect::<Vec<_>>())
        }
        Request::ItemLimits(i) => {
            let i = item::from_data(&i)?;
            ok((i.max_stack(), crate::stats::max_damage(&i)))
        }
        Request::EntityState(e) => ok(find(s, e).map_or(0, |id| entity_state(s, id))),
        Request::OwnerOf(e) => ok(find(s, e).and_then(|id| s.mob(id)?.owner).map(|o| o.as_u128())),
        Request::TargetOf(e) => {
            let target = find(s, e).and_then(|id| s.mob(id)?.target);
            ok(target.and_then(|t| s.body(t)).map(body_ref))
        }
        Request::Translate { protocols, entry, f } => {
            let shared = s.plugins.slot(plugin).ok_or("unloaded")?.shared.clone();
            connections::add_translator(s, &shared, protocols, Job { entry, f, input: vec![], translator: true }).and_then(ok)
        }
    }
}

const DYES: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// Where a container keeps its items.
enum Store {
    Blocks(Dim, Vec<(gourd_world::BlockPos, usize)>),
    Ender(EntityId),
    Cargo(EntityId),
}
fn container(s: &mut Server, c: ContainerRef) -> Result<Option<Store>, String> {
    Ok(match c {
        ContainerRef::Block(d, p) => {
            let (d, p) = block_at(s, d, p)?;
            let slots = crate::containers::slots(s, d, p);
            (!slots.is_empty()).then_some(Store::Blocks(d, slots))
        }
        ContainerRef::Ender(e) => player_id(s, e).map(Store::Ender),
        ContainerRef::Entity(e) => {
            let Some(id) = find(s, e).filter(|id| !is_removed(s, *id) && s.mob(*id).is_none_or(|m| m.alive())) else { return Ok(None) };
            crate::cargo::fill(s, id, None);
            s.body(id).filter(|b| !b.cargo.is_empty()).map(|_| Store::Cargo(id))
        }
    })
}
impl Store {
    fn size(&self, s: &Server) -> usize {
        match self {
            Store::Blocks(_, slots) => slots.len(),
            Store::Ender(p) => s.players.get(p).map_or(0, |p| p.ender_chest.len()),
            Store::Cargo(e) => s.body(*e).map_or(0, |b| b.cargo.len()),
        }
    }
    fn items(&self, s: &Server) -> Vec<ItemStack> {
        match self {
            Store::Blocks(d, slots) => slots.iter().map(|at| crate::containers::item_at(s, *d, *at).clone()).collect(),
            Store::Ender(p) => s.players.get(p).map_or(vec![], |p| p.ender_chest.clone()),
            Store::Cargo(e) => s.body(*e).map_or(vec![], |b| b.cargo.clone()),
        }
    }
    fn set(&self, s: &mut Server, slot: usize, i: ItemStack) {
        match self {
            Store::Blocks(d, slots) => crate::containers::set_item(s, *d, slots[slot], i),
            Store::Ender(p) => {
                if let Some(to) = s.players.get_mut(p).and_then(|p| p.ender_chest.get_mut(slot)) {
                    *to = i;
                }
            }
            Store::Cargo(e) => {
                if let Some(to) = s.body_mut(*e).and_then(|b| b.cargo.get_mut(slot)) {
                    *to = i;
                }
            }
        }
    }
}
/// An item for one slot. More than 99 could not be saved.
fn stack(i: &ItemData) -> Result<ItemStack, String> {
    if i.count > 99 {
        return Err(format!("a slot can hold at most 99 items, not {}", i.count));
    }
    item::from_data(i)
}
/// Stacks as they may lie around.
fn split(list: Vec<ItemStack>) -> Vec<ItemStack> {
    let mut out = vec![];
    for mut i in list {
        let max = i.max_stack().max(1);
        while !i.is_empty() && out.len() < 1000 {
            out.push(i.take(max));
        }
    }
    out
}
/// What the block that is being broken will drop.
fn drops(s: &mut Server) -> Vec<ItemStack> {
    let Some(b) = s.plugins.breaking.clone() else { return vec![] };
    if let Some(d) = b.drops {
        return d;
    }
    let rolled = crate::loot::player_drops(s, b.player, b.dim, b.pos, b.state);
    if let Some(b) = &mut s.plugins.breaking {
        b.drops = Some(rolled.clone());
    }
    rolled
}

pub fn log(plugin: &str, level: u8, m: &str) {
    let m = text::parse(m).to_plain();
    match level {
        0 => tracing::error!("[{plugin}] {m}"),
        1 => tracing::warn!("[{plugin}] {m}"),
        2 => tracing::info!("[{plugin}] {m}"),
        _ => tracing::debug!("[{plugin}] {m}"),
    }
}
/// The requests that need no server, so that workers can use them too. `None` for all others.
pub fn facts(r: Request) -> Option<Answer> {
    let known = |state: State| state.min(gourd_data::state_count() as u16 - 1);
    Some(match r {
        Request::CheckName(kind, name) => names::id(kind, &name).and_then(|_| ok(())),
        Request::Names(kind) => ok(names::all(kind)),
        Request::StateName(state) => ok(gourd_data::strip_ns(&gourd_data::state_string(known(state))).to_owned()),
        Request::ParseState(t) => names::state(&t).and_then(ok),
        Request::StateMatches(state, pattern) => names::state_matches(known(state), &pattern).and_then(ok),
        Request::ItemMatches(item, pattern) => names::item_matches(&item, &pattern).and_then(ok),
        Request::Now => ok(std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64)),
        _ => return None,
    })
}

fn is_removed(s: &Server, id: EntityId) -> bool {
    s.worlds.iter().any(|w| w.entities.get(&id).is_some_and(|e| e.removed))
}

fn slot_index(p: &Player, slot: Slot) -> Result<usize, String> {
    Ok(match slot {
        Slot::Hand => p.inventory.hand_slot(0),
        Slot::OffHand => 45,
        Slot::Helmet => 5,
        Slot::Chestplate => 6,
        Slot::Leggings => 7,
        Slot::Boots => 8,
        Slot::Hotbar(n) if n < 9 => 36 + n as usize,
        Slot::Main(n) if n < 27 => 9 + n as usize,
        Slot::Hotbar(n) => return Err(format!("there is no hotbar slot {n}, use 0 to 8")),
        Slot::Main(n) => return Err(format!("there is no slot {n} in the main inventory, use 0 to 26")),
    })
}
fn slot_name(i: usize) -> Slot {
    match i {
        5 => Slot::Helmet,
        6 => Slot::Chestplate,
        7 => Slot::Leggings,
        8 => Slot::Boots,
        45 => Slot::OffHand,
        36.. => Slot::Hotbar(i as u8 - 36),
        _ => Slot::Main(i as u8 - 9),
    }
}

fn entity_info(s: &Server, r: EntityRef) -> EntityInfo {
    let Some(id) = find(s, r) else {
        return ui::hologram(s, r)
            .map(|(d, p)| EntityInfo { kind: "text_display".into(), place: place(d, p), ..Default::default() })
            .unwrap_or_default();
    };
    let Some(b) = s.body(id) else { return EntityInfo::default() };
    let max = if b.ty().attributes.contains_key("max_health") { crate::stats::max_health(b) } else { 0.0 };
    let (player, entity) = (s.players.get(&id), s.world(b.dim).entities.get(&id));
    let (health, item) = match (player, entity.map(|e| &e.kind)) {
        (Some(p), _) => (p.vitals.health, None),
        (_, Some(Kind::Mob(m))) => (m.health, None),
        (_, Some(Kind::Item(i))) => (0.0, Some(item::to_data(&i.item))),
        _ => (0.0, None),
    };
    let custom_name = || {
        let mut r = b.meta.get(metadata::ENTITY_DATA_CUSTOM_NAME)?;
        if !r.bool().ok()? {
            return None;
        }
        Some(text::to_legacy(&gourd_protocol::Nbt::read_network(&mut r).ok()??))
    };
    EntityInfo {
        kind: b.ty().name.into(),
        name: player.map(|p| p.profile.name.clone()).or_else(custom_name),
        place: Place { yaw: b.yaw, pitch: b.pitch, ..place(b.dim, b.pos) },
        eye: b.eye().into(),
        velocity: b.vel.into(),
        on_ground: b.on_ground,
        is_player: player.is_some(),
        is_mob: matches!(entity.map(|e| &e.kind), Some(Kind::Mob(_))),
        health,
        max_health: max.max(health),
        age: b.age,
        item,
        vehicle: b.vehicle.and_then(|v| entity_ref(s, v)),
    }
}
fn place(d: Dim, p: Vec3) -> Place {
    Place { world: dim(d), pos: p.into(), yaw: 0.0, pitch: 0.0 }
}
pub fn mode(m: GameMode) -> types::GameMode {
    match m {
        GameMode::Survival => types::GameMode::Survival,
        GameMode::Creative => types::GameMode::Creative,
        GameMode::Adventure => types::GameMode::Adventure,
        GameMode::Spectator => types::GameMode::Spectator,
    }
}
fn player_info(p: &Player) -> PlayerInfo {
    let v = &p.vitals;
    PlayerInfo {
        gamemode: mode(p.gamemode),
        food: v.food,
        saturation: v.saturation,
        xp_level: v.xp_level,
        xp_progress: v.xp_progress,
        ping: p.ping,
        op_level: p.op_level,
        sneaking: p.sneaking,
        sprinting: p.sprinting,
        flying: p.flying,
        can_fly: p.may_fly(),
        fly_speed: p.fly_speed,
        walk_speed: p.walk_speed,
        hotbar_slot: p.inventory.selected as u8,
        dead: p.dead,
        language: p.info.locale.clone(),
        address: p.conn.addr.ip().to_string(),
    }
}

/// The bits of [`gourd_plugin_types::state`].
fn entity_state(s: &Server, id: EntityId) -> u32 {
    use gourd_plugin_types::state::*;
    let Some(b) = s.body(id) else { return 0 };
    let shared = b.meta.get(metadata::ENTITY_DATA_SHARED_FLAGS_ID).and_then(|mut r| r.u8().ok()).unwrap_or(0);
    let yes = |field| b.meta.get(field).and_then(|mut r| r.bool().ok()).unwrap_or(false);
    let (mob, player) = (s.mob(id), s.players.get(&id));
    let all = [
        (BURNING, b.living.fire > 0),
        (GLOWING, shared & 1 << 6 != 0),
        (INVISIBLE, shared & 1 << 5 != 0),
        (SILENT, yes(metadata::ENTITY_DATA_SILENT)),
        (NO_GRAVITY, yes(metadata::ENTITY_DATA_NO_GRAVITY)),
        (BABY, mob.is_some_and(|m| m.baby())),
        (TAME, mob.is_some_and(|m| m.tame)),
        (SITTING, mob.is_some_and(|m| m.sitting)),
        (SLEEPING, player.is_some_and(|p| p.vitals.sleeping.is_some())),
        (GLIDING, player.is_some_and(|p| p.vitals.gliding.is_some())),
        (SWIMMING, player.is_some() && shared & 1 << 4 != 0),
    ];
    all.iter().filter(|b| b.1).map(|b| b.0).sum()
}

fn change_entity(s: &mut Server, id: EntityId, c: EntityChange) -> Result<(), String> {
    let is_player = s.players.contains_key(&id);
    let flags = metadata::ENTITY_DATA_SHARED_FLAGS_ID;
    match c {
        EntityChange::Teleport(p) => {
            teleport(s, id, dim_back(p.world), position(p.pos)?, Some((number(p.yaw)?, number(p.pitch)?.clamp(-90.0, 90.0))))
        }
        EntityChange::Move(d, p) => teleport(s, id, dim_back(d), position(p)?, None),
        EntityChange::Velocity(v) => {
            let v = velocity(v)?;
            if let Some(b) = s.body_mut(id) {
                (b.vel, b.push) = (v, true);
            }
        }
        EntityChange::Health(h) => set_health(s, id, number(h)?),
        EntityChange::Heal(h) => survival::heal(s, id, number(h)?.max(0.0)),
        EntityChange::Damage { amount, attacker, kind } => {
            let kind = names::id(NameKind::DamageType, &kind)?;
            let cause = match attacker.and_then(|a| find(s, a)) {
                Some(a) => Cause::by(kind, a),
                None => Cause::new(kind),
            };
            survival::hurt(s, id, number(amount)?.max(0.0), cause);
        }
        EntityChange::Effect { name, level, ticks } => {
            let effect = names::id(NameKind::Effect, &name)?;
            survival::add_effect(s, id, effect, level.clamp(0, 255), ticks.max(1));
        }
        EntityChange::ClearEffect(name) => {
            let effect = name.map(|n| names::id(NameKind::Effect, &n)).transpose()?;
            survival::clear_effect(s, id, effect);
        }
        EntityChange::Name(n) => {
            if is_player {
                return Err("the name above players can't be changed, use set_tab_name for the player list".into());
            }
            if let Some(b) = s.body_mut(id) {
                b.meta.set(metadata::ENTITY_DATA_CUSTOM_NAME_VISIBLE, |p| p.bool(n.is_some()));
                b.meta.set(metadata::ENTITY_DATA_CUSTOM_NAME, |p| p.option(n, |p, n| p.text(&text::parse(&n))));
            }
        }
        EntityChange::Glowing(on) => s.body_mut(id).into_iter().for_each(|b| b.meta.set_bit(flags, 6, on)),
        EntityChange::Invisible(on) => s.body_mut(id).into_iter().for_each(|b| b.meta.set_bit(flags, 5, on)),
        EntityChange::Gravity(on) => s.body_mut(id).into_iter().for_each(|b| b.meta.set(metadata::ENTITY_DATA_NO_GRAVITY, |p| p.bool(!on))),
        EntityChange::Silent(on) => s.body_mut(id).into_iter().for_each(|b| b.meta.set(metadata::ENTITY_DATA_SILENT, |p| p.bool(on))),
        EntityChange::Equip(slot, i) => {
            let i = item::from_data(&i)?;
            if let Some(p) = s.players.get(&id) {
                let n = slot_index(p, slot)?;
                s.set_slot(id, n, i);
            } else if let Some(b) = s.body_mut(id) {
                let n = match slot {
                    Slot::OffHand => 1,
                    Slot::Boots => 2,
                    Slot::Leggings => 3,
                    Slot::Chestplate => 4,
                    Slot::Helmet => 5,
                    _ => 0,
                };
                b.equipment[n] = i;
            }
        }
        EntityChange::Ride(vehicle) => {
            let vehicle = vehicle.and_then(|v| find(s, v));
            let above = |mut v: Option<EntityId>| {
                // no circles
                for _ in 0..16 {
                    match v {
                        Some(e) if e == id => return true,
                        Some(e) => v = s.body(e).and_then(|b| b.vehicle),
                        None => return false,
                    }
                }
                true
            };
            if above(vehicle) {
                return Err("an entity can't ride itself".into());
            }
            if vehicle.is_some_and(|v| s.body(v).map(|b| b.dim) != s.body(id).map(|b| b.dim)) {
                return Err("the vehicle is in another world".into());
            }
            if let Some(old) = s.body_mut(id).and_then(|b| std::mem::replace(&mut b.vehicle, vehicle))
                && let Some(o) = s.body_mut(old)
            {
                o.passengers.retain(|p| *p != id);
            }
            if let Some(v) = vehicle.and_then(|v| s.body_mut(v)) {
                v.passengers.push(id);
            }
        }
        EntityChange::Fire(0) => {
            if let Some(b) = s.body_mut(id) {
                b.living.fire = 0;
                b.meta.set_bit(flags, 0, false);
            }
        }
        EntityChange::Fire(ticks) => survival::ignite(s, id, ticks.clamp(1, 1_000_000)),
        EntityChange::MaxHealth(h) => {
            let h = number(h)?.clamp(1.0, 1024.0);
            if let Some(b) = s.body_mut(id).filter(|b| !b.ty().attributes.is_empty()) {
                b.attributes.insert("max_health", h as f64);
                let most = crate::stats::max_health(b);
                if let Some(now) = survival::health(s, id).filter(|h| *h > most) {
                    set_health(s, id, now.min(most));
                }
            }
        }
        EntityChange::Baby(on) => {
            let young = s.body(id).is_some_and(|b| b.ty().supers.contains(&"AgeableMob"));
            let Some(e) = s.entity_mut(id) else { return Ok(()) };
            use gourd_data::entity::*;
            // the ones that never grow up
            const SMALL: [u16; 7] = [ZOMBIE, HUSK, DROWNED, ZOMBIE_VILLAGER, ZOMBIFIED_PIGLIN, PIGLIN, ZOGLIN];
            let small = SMALL.contains(&e.body.kind);
            let kind = e.body.ty().name;
            let m = e.mob_mut().filter(|_| young || small).ok_or_else(|| format!("a {kind} has no young ones"))?;
            if small {
                m.small = on;
            } else {
                m.age = if on { -24000 } else { 0 };
            }
            m.changed = true;
        }
        EntityChange::Owner(owner) => {
            let Some(e) = s.entity_mut(id) else { return Ok(()) };
            let can = ["TamableAnimal", "AbstractHorse"].iter().any(|c| e.body.ty().supers.contains(c));
            let kind = e.body.ty().name;
            let m = e.mob_mut().filter(|_| can).ok_or_else(|| format!("a {kind} can't be tamed"))?;
            (m.tame, m.owner, m.changed) = (owner.is_some(), owner.map(uuid::Uuid::from_u128), true);
            m.persistent |= m.tame;
            m.sitting &= m.tame;
            m.target = None;
        }
        EntityChange::Target(t) => {
            let t = t.and_then(|t| find(s, t)).filter(|t| *t != id);
            if let Some(m) = s.mob_mut(id) {
                m.target = t;
                m.anger = if t.is_some() { 600 } else { 0 };
            }
        }
        EntityChange::Text(_) => return Err("only holograms have text".into()),
        EntityChange::Remove => {
            if !is_player {
                s.worlds.iter_mut().filter_map(|w| w.entities.get_mut(&id)).for_each(|e| e.removed = true);
            }
        }
    }
    Ok(())
}

fn teleport(s: &mut Server, id: EntityId, d: Dim, pos: Vec3, look: Option<(f32, f32)>) {
    let b = block_pos(pos);
    s.load_chunk_now(d, (b.0 >> 4, b.2 >> 4));
    let Some(old) = s.body(id).map(|b| b.dim) else { return };
    if let Some(p) = s.players.get(&id) {
        let (yaw, pitch) = look.unwrap_or((p.body.yaw, p.body.pitch));
        super::hooks::send_to(s, id, (d, pos, yaw, pitch));
        return;
    }
    if old != d {
        // nobody rides from one world into another
        let riders = s.body(id).map_or(vec![], |b| b.passengers.clone());
        riders.into_iter().chain([id]).for_each(|r| crate::mobs::dismount(s, r));
    }
    let Some(mut e) = s.world_mut(old).entities.remove(&id) else { return };
    e.body.pos = pos;
    e.body.fall_distance = 0.0;
    if let Some((yaw, pitch)) = look {
        (e.body.yaw, e.body.pitch, e.body.head_yaw) = (yaw, pitch, yaw);
    }
    e.body.dim = d;
    s.world_mut(d).entities.insert(id, e);
}

fn set_health(s: &mut Server, id: EntityId, h: f32) {
    if h <= 0.0 {
        survival::hurt(s, id, f32::MAX, Cause::new(gourd_data::damage_type::GENERIC_KILL));
        return;
    }
    if let Some(p) = s.players.get_mut(&id) {
        if !p.dead {
            p.vitals.health = h.min(1024.0);
            survival::send_all(s, id);
        }
        return;
    }
    for w in &mut s.worlds {
        if let Some(Kind::Mob(m)) = w.entities.get_mut(&id).map(|e| &mut e.kind) {
            m.health = h;
        }
    }
}

fn change_player(s: &mut Server, id: EntityId, c: PlayerChange) -> Result<(), String> {
    let Some(p) = s.players.get_mut(&id) else { return Ok(()) };
    match c {
        PlayerChange::Gamemode(m) => {
            let m = GameMode::from_id(m as i32).unwrap_or(GameMode::Survival);
            s.set_gamemode(id, m);
        }
        PlayerChange::Food(f) => {
            p.vitals.food = f.clamp(0, 20);
            survival::send_all(s, id);
        }
        PlayerChange::Saturation(v) => {
            p.vitals.saturation = number(v)?.clamp(0.0, 20.0);
            survival::send_all(s, id);
        }
        PlayerChange::XpLevel(l) => {
            p.vitals.xp_level = l.max(0);
            survival::send_all(s, id);
        }
        PlayerChange::XpProgress(v) => {
            p.vitals.xp_progress = number(v)?.clamp(0.0, 1.0);
            survival::send_all(s, id);
        }
        PlayerChange::AddXp(n) => survival::add_xp(s, id, n),
        PlayerChange::AllowFlight(on) => {
            p.fly_allowed = on;
            p.flying &= p.may_fly();
            p.send_abilities();
        }
        PlayerChange::Flying(on) => {
            p.fly_allowed |= on;
            p.flying = on;
            p.send_abilities();
        }
        PlayerChange::FlySpeed(v) => {
            p.fly_speed = number(v)?.clamp(0.0, 20.0);
            p.send_abilities();
        }
        PlayerChange::WalkSpeed(v) => {
            p.walk_speed = number(v)?.clamp(0.0, 10.0);
            p.send_abilities();
            // the client walks by the attribute, the ability only changes its view
            let speed = p.body.ty().attributes.get("movement_speed").copied().unwrap_or(0.1) * p.walk_speed as f64;
            let attribute = gourd_data::attribute::MOVEMENT_SPEED as i32;
            p.send(Packet::new(s2c::UPDATE_ATTRIBUTES).varint(id).varint(1).varint(attribute).f64(speed).varint(0));
        }
        PlayerChange::HotbarSlot(n) => {
            if n > 8 {
                return Err(format!("there is no hotbar slot {n}, use 0 to 8"));
            }
            p.inventory.selected = n as usize;
            p.send(Packet::new(s2c::SET_HELD_SLOT).varint(n as i32));
            s.held_item_changed(id);
        }
        PlayerChange::Kick(reason) => s.kick(id, text::parse(&reason)),
        PlayerChange::Respawn => {
            if p.dead {
                survival::respawn(s, id);
            }
        }
        PlayerChange::Permission(permission, on) => {
            let name = p.profile.name.clone();
            s.plugins.permissions.set(&name, permission, on, &s.config.plugin_dir).map_err(|e| format!("{e:#}"))?;
        }
    }
    Ok(())
}

fn fill(s: &mut Server, d: Dim, a: types::BlockPos, b: types::BlockPos, state: &str, only: Option<&str>) -> Result<u32, String> {
    let state = names::state(state)?;
    let (lo, hi) = ([a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)], [a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)]);
    position(types::BlockPos::new(lo[0], lo[1], lo[2]).into())?;
    position(types::BlockPos::new(hi[0], hi[1], hi[2]).into())?;
    let (y0, y1) = (lo[1].max(d.min_y()), hi[1].min(d.min_y() + d.height() - 1));
    let size = |a: i32, b: i32| (b as i64 - a as i64 + 1).max(0);
    // each side is at most 60 million, so this can't overflow with a height of 384
    let n = size(lo[0], hi[0]).saturating_mul(size(lo[2], hi[2])).saturating_mul(size(y0, y1));
    if n > FILL_LIMIT {
        return Err(format!("this box has {n} blocks, at most {FILL_LIMIT} can be filled at once"));
    }
    if n == 0 {
        return Ok(0); // above or below the world
    }
    let chunks = (lo[0] >> 4..=hi[0] >> 4).flat_map(|x| (lo[2] >> 4..=hi[2] >> 4).map(move |z| (x << 4, 0, z << 4)));
    if chunks.filter(|p| !s.world(d).loaded(*p)).nth(LOAD_LIMIT).is_some() {
        return Err(format!("this box touches more than {LOAD_LIMIT} chunks that are not loaded; fill it in smaller parts"));
    }
    if let Some(o) = only {
        names::state_matches(0, o)?;
    }
    let mut matches = std::collections::HashMap::<State, bool>::new();
    let mut changed = 0;
    for x in lo[0]..=hi[0] {
        for z in lo[2]..=hi[2] {
            s.load_chunk_now(d, (x >> 4, z >> 4));
            for y in y0..=y1 {
                let old = s.block(d, (x, y, z));
                let fits = only.is_none_or(|o| *matches.entry(old).or_insert_with(|| names::state_matches(old, o).unwrap_or(false)));
                if fits && old != state {
                    s.set_block(d, (x, y, z), state);
                    changed += 1;
                }
            }
        }
    }
    Ok(changed)
}

fn raycast(s: &Server, d: Dim, from: Vec3, dir: Vec3, length: f64, entities: bool, ignore: Option<EntityId>) -> Option<HitData> {
    let w = s.world(d);
    let block = crate::physics::raycast(w, from, dir.map(|c| c * length));
    let reach = block.map_or(length, |b| distance(from, b.2));
    let hit = |b: &Body| {
        let (half, h) = (b.ty().width / 2.0, b.ty().height);
        let (min, max) = ([b.pos[0] - half, b.pos[1], b.pos[2] - half], [b.pos[0] + half, b.pos[1] + h, b.pos[2] + half]);
        let (mut near, mut far) = (0.0f64, reach);
        for i in 0..3 {
            if dir[i].abs() < 1e-9 {
                if from[i] < min[i] || from[i] > max[i] {
                    return None;
                }
            } else {
                let (a, b) = ((min[i] - from[i]) / dir[i], (max[i] - from[i]) / dir[i]);
                (near, far) = (near.max(a.min(b)), far.min(a.max(b)));
            }
        }
        (near <= far).then_some((near, body_ref(b)))
    };
    let spectator = |p: &&Player| p.gamemode != GameMode::Spectator && !p.dead;
    let bodies = s.players.values().filter(spectator).map(|p| &p.body).chain(w.entities.values().filter(|e| !e.removed).map(|e| &e.body));
    let entity =
        if entities { bodies.filter(|b| b.dim == d && Some(b.id) != ignore).filter_map(hit).min_by(|a, b| a.0.total_cmp(&b.0)) } else { None };
    if let Some((t, e)) = entity {
        let pos: Vec3 = std::array::from_fn(|i| from[i] + dir[i] * t);
        return Some(HitData { pos: pos.into(), block: None, face: None, entity: Some(e) });
    }
    let (p, face, at) = block?;
    Some(HitData {
        pos: at.into(),
        block: Some(BlockRef { world: dim(d), pos: p.into(), state: w.get(p) }),
        face: Some(crate::blocks::FACE_NAMES[face].into()),
        entity: None,
    })
}

/// A sound that follows the player.
fn sound_for(p: &Player, id: u16, volume: f32, pitch: f32) {
    let packet = Packet::new(s2c::SOUND_ENTITY).varint(id as i32 + 1).varint(0).varint(p.body.id);
    p.send(packet.f32(volume).f32(pitch).i64(rand::random()));
}

fn particles(at: Vec3, w: &Particle) -> Result<Packet, String> {
    let id = names::id(NameKind::Particle, &w.name)?;
    let name = gourd_data::name_of("particle_type", id);
    let argb = (w.color | 0xFF00_0000) as i32;
    let of = |kind: &str| w.of.as_deref().ok_or_else(|| format!("the particle \"{name}\" needs {kind}: particles(\"{name}\").of(\"...\")"));
    let k = Packet::new(s2c::LEVEL_PARTICLES).varint(id as i32);
    let k = match name {
        "dust" => k.i32(w.color as i32 & 0xFF_FFFF).f32(number(w.size)?.clamp(0.01, 4.0)),
        "dust_color_transition" => k.i32(w.color as i32 & 0xFF_FFFF).i32(0xFF_FFFF).f32(number(w.size)?.clamp(0.01, 4.0)),
        "entity_effect" | "flash" | "tinted_leaves" => k.i32(argb),
        "effect" | "instant_effect" => k.i32(argb).f32(1.0),
        "dragon_breath" => k.f32(1.0),
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => k.varint(names::state(of("a block")?)? as i32),
        "item" => k.varint(names::id(NameKind::Item, of("an item")?)? as i32).varint(1).varint(0).varint(0),
        "geyser" | "geyser_base" | "geyser_poof" | "geyser_plume" | "sculk_charge" | "vibration" | "trail" | "current_down" | "bubble_column_up"
        | "shriek" => {
            return Err(format!("the particle \"{name}\" is not supported"));
        }
        _ => k,
    };
    let speed = number(w.speed)?;
    let spread = position(w.spread)?;
    Ok(k.bool(false)
        .bool(false)
        .f64(at[0])
        .f64(at[1])
        .f64(at[2])
        .f32(spread[0] as f32)
        .f32(spread[1] as f32)
        .f32(spread[2] as f32)
        .f32(speed)
        .f32(speed)
        .f32(speed)
        .varint(w.count.clamp(0, 5000))
        .varint(0))
}
