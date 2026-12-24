//! Loading, generating, saving and streaming chunks.
use crate::server::Server;
use gourd_data::fast::{HashMap, HashSet};
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::{Nbt, Packet, compound};
use gourd_world::{Chunk, ChunkPos, Dim};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Chunks out to this many beyond the view distance stay loaded.
const KEEP: i32 = 2;
/// Ticks between autosaves, 5 minutes.
const AUTOSAVE: u64 = 6000;

/// Chunks that stay loaded are tickets in vanilla's files.
pub(crate) fn read_forced(n: Option<Nbt>) -> BTreeSet<ChunkPos> {
    let read = |t: &Nbt| match t.get("chunk_pos")? {
        Nbt::IntArray(p) if t.str("type").map(gourd_data::strip_ns) == Some("forced") => Some((*p.first()?, *p.get(1)?)),
        _ => None,
    };
    n.as_ref().and_then(|n| n.get("tickets")).map_or(&[][..], Nbt::as_list).iter().filter_map(read).collect()
}
pub(crate) fn write_forced(all: &BTreeSet<ChunkPos>) -> Nbt {
    // the level that keeps entities going
    let ticket = |(x, z): &ChunkPos| compound! { "chunk_pos" => vec![*x, *z], "type" => "minecraft:forced", "level" => 31 };
    compound! { "tickets" => all.iter().map(ticket).collect::<Vec<Nbt>>() }
}

fn in_view(center: ChunkPos, c: ChunkPos, dist: i32) -> bool {
    (c.0 - center.0).abs() <= dist && (c.1 - center.1).abs() <= dist
}
/// Every chunk within `dist`, nearest first.
pub fn area(center: ChunkPos, dist: i32) -> Vec<ChunkPos> {
    let mut v: Vec<ChunkPos> = (-dist..=dist).flat_map(|x| (-dist..=dist).map(move |z| (center.0 + x, center.1 + z))).collect();
    v.sort_by_key(|c| (c.0 - center.0).pow(2) + (c.1 - center.1).pow(2));
    v
}

/// Chunks that may be on their way for players at once. More would only wait in line, and by the time they are done
/// nobody may want them any more.
const MAX_PENDING: usize = 96;
/// Ticks for which an encoded chunk is kept for other players.
const ENCODED: u64 = 100;

impl Server {
    /// Starts loading a chunk in the background unless it is loaded or on its way.
    pub fn request_chunk(&mut self, dim: Dim, pos: ChunkPos) {
        let w = self.world_mut(dim);
        if w.chunks.contains_key(&pos) || !w.pending.insert(pos) {
            return;
        }
        let (tx, storage, generator) = (self.chunk_tx.clone(), self.storage.clone(), self.generator.clone());
        let (animals, closing) = (self.config.spawn_mobs, self.closing.clone());
        crate::jobs::slow(move || {
            if closing.load(Ordering::Relaxed) {
                return;
            }
            let c = storage.load(dim, pos).unwrap_or_else(|e| {
                tracing::error!("chunk {pos:?} in {} can't be read, making a new one: {e:#}", dim.name());
                None
            });
            // they are stored separately and may have survived
            let entities = if c.is_none() { storage.entities(dim, pos) } else { vec![] };
            // the server waits for the last chunk before it closes the storage
            drop(storage);
            let generate = || {
                let mut c = generator.generate(dim, pos);
                if !entities.is_empty() {
                    c.entities = entities;
                } else if animals {
                    crate::mobs::populate(&mut c);
                }
                c
            };
            // a panic in this thread would end the whole server; the empty chunk is only saved if somebody builds there
            let mut c = c.or_else(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(generate)).ok()).unwrap_or_else(|| {
                tracing::error!("chunk {pos:?} in {} could not be generated and stays empty, please report this", dim.name());
                Chunk::new(dim, pos)
            });
            c.compact();
            gourd_world::light::prepare(&mut c);
            let structures = std::panic::AssertUnwindSafe(|| generator.structures(dim, pos));
            c.structures = std::panic::catch_unwind(structures).unwrap_or_default();
            let _ = tx.send(c);
        });
    }
    /// Loads a chunk right now.
    pub fn load_chunk_now(&mut self, dim: Dim, pos: ChunkPos) {
        while !self.world(dim).chunks.contains_key(&pos) {
            self.request_chunk(dim, pos);
            match self.chunk_rx.recv() {
                Ok(c) => self.add_chunk(c),
                Err(_) => return,
            }
        }
    }
    fn add_chunk(&mut self, mut c: Chunk) {
        let (dim, pos) = (c.dim, c.pos);
        let (entities, ticks) = (std::mem::take(&mut c.entities), std::mem::take(&mut c.ticks));
        c.entities_live = true;
        c.dirty |= !entities.is_empty(); // they may be gone or elsewhere at the next save
        let flows = std::mem::take(&mut c.flows);
        let w = self.world_mut(dim);
        w.pending.remove(&pos);
        w.updates.forget(pos);
        w.habitats.forget(pos);
        w.altered.note(pos);
        w.portals.insert(pos, crate::portals::scan(&c));
        w.chunks.insert(pos, c);
        let relit = gourd_world::light::join(&mut w.chunks, pos);
        w.relit.extend(relit);
        for (p, block, delay) in ticks {
            let here = gourd_data::info(self.block(dim, p));
            let fluid = match block {
                gourd_data::block::WATER => 1,
                gourd_data::block::LAVA => 2,
                _ => 0,
            };
            if fluid != 0 && here.fluid_kind() == fluid {
                crate::fluids::schedule(self, dim, p);
            } else if here.block == block {
                self.schedule_tick(dim, p, delay.max(0) as u64);
            }
        }
        self.load_entities(dim, pos, entities);
        for p in flows {
            crate::fluids::schedule(self, dim, p);
        }
        crate::containers::chunk_loaded(self, dim, pos);
        crate::devices::chunk_loaded(self, dim, pos);
        crate::portals::chunk_loaded(self, dim, pos);
    }

    pub fn tick_chunks(&mut self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(15)
            && let Ok(c) = self.chunk_rx.try_recv()
        {
            self.add_chunk(c);
        }
        crate::light::tick(self, Duration::from_millis(10));
        self.send_block_changes();
        // somebody else first each time, so that all get their share
        let mut ids: Vec<_> = self.players.iter().filter(|(_, p)| p.wants_chunks()).map(|(id, _)| *id).collect();
        ids.sort_unstable();
        let first = self.tick as usize % ids.len().max(1);
        ids.rotate_left(first);
        let share = (MAX_PENDING / ids.len().max(1)).max(4);
        for id in ids {
            self.stream_chunks(id, share);
        }
        if self.tick % ENCODED == 0 {
            let now = self.tick;
            self.worlds.iter_mut().for_each(|w| w.encoded.retain(|_, (t, _)| *t + ENCODED > now));
        }
        if self.tick % 20 == 0 {
            Dim::ALL.iter().for_each(|d| self.generator.expect(*d, self.players.values().filter(|p| p.body.dim == *d).count()));
        }
        if self.tick % 100 == 0 {
            self.unload_chunks();
        }
        if self.tick % 20 == 1 {
            for dim in Dim::ALL {
                let w = self.world(dim);
                // whatever got somewhere without a chunk, by a teleport for instance, is saved with it
                let lost = w.entities.values().map(|e| e.body.chunk());
                let missing: HashSet<ChunkPos> = w.forced.iter().copied().chain(lost).filter(|c| !w.chunks.contains_key(c)).collect();
                missing.into_iter().for_each(|c| self.request_chunk(dim, c));
            }
        }
        if self.autosave && self.tick % AUTOSAVE == AUTOSAVE - 1 {
            self.save_soon();
        }
        let some = self.save_queue.len().min(8);
        let some = self.save_queue.split_off(self.save_queue.len() - some);
        for dim in Dim::ALL {
            self.save_chunks(dim, some.iter().filter(|c| c.0 == dim).map(|c| c.1).collect(), false);
        }
    }

    /// Sends whole chunks again to everybody who has them, after changes that have no packet of their own.
    pub fn resend_chunks(&self, dim: Dim, chunks: impl Iterator<Item = ChunkPos>) {
        for (at, c) in chunks.filter_map(|at| Some((at, self.world(dim).chunks.get(&at)?))) {
            let mut packet = None;
            for p in self.players.values().filter(|p| p.body.dim == dim && p.chunks.contains(&at)) {
                p.conn.send_bytes(packet.get_or_insert_with(|| c.to_packet().build()).clone());
            }
        }
    }

    /// The packet of a loaded chunk, encoded on another thread.
    fn encoded(&mut self, dim: Dim, pos: ChunkPos) -> Option<crate::net::Later> {
        let (now, compression) = (self.tick, self.config.compression());
        let w = self.world_mut(dim);
        if let Some((_, l)) = w.encoded.get(&pos) {
            return Some(l.clone());
        }
        let view = w.chunks.get(&pos)?.view();
        let (tx, rx) = tokio::sync::watch::channel(None);
        w.encoded.insert(pos, (now, rx.clone()));
        crate::jobs::quick(move || {
            let mut out = vec![];
            gourd_protocol::frame::encode(&view.to_packet().buf, compression, &mut out);
            let _ = tx.send(Some(out.into()));
        });
        Some(rx)
    }

    /// Sends a player what is ready around it and asks for at most `share` missing chunks.
    fn stream_chunks(&mut self, id: i32, share: usize) {
        let Some(p) = self.players.get_mut(&id) else { return };
        let (dim, center, dist) = (p.body.dim, p.body.chunk(), p.view_distance);
        if p.chunk_center != Some((dim, center, dist)) {
            p.chunk_center = Some((dim, center, dist));
            p.conn.send(Packet::new(s2c::SET_CHUNK_CACHE_CENTER).varint(center.0).varint(center.1));
            let gone: Vec<ChunkPos> = p.chunks.iter().filter(|c| !in_view(center, **c, dist)).copied().collect();
            for c in gone {
                p.chunks.remove(&c);
                p.conn.send(Packet::new(s2c::FORGET_LEVEL_CHUNK).i64((c.0 as u32 as i64) | (c.1 as i64) << 32));
            }
            p.wanted = area(center, dist).into_iter().filter(|c| !p.chunks.contains(c)).collect();
        }
        if p.wanted.is_empty() || p.batches_in_flight >= 4 {
            return;
        }
        // Keep a window of nearby chunks loading, and send what is ready.
        let (conn, budget) = (p.conn.clone(), (p.chunk_rate.ceil() as usize).clamp(1, 64));
        let (w, wanted) = (&self.worlds[dim as usize], &p.wanted);
        // Neighbours in view first, as their light still changes this chunk.
        let around = |c: ChunkPos| (-1..=1).flat_map(move |x| (-1..=1).map(move |z| (c.0 + x, c.1 + z))).filter(|c| in_view(center, *c, dist));
        let on_their_way: usize = self.worlds.iter().map(|w| w.pending.len()).sum();
        let room = share.min(MAX_PENDING.saturating_sub(on_their_way));
        let (mut ready, mut missing) = (vec![], vec![]);
        for &c in wanted.iter().take(64) {
            if ready.len() >= budget && missing.len() >= room {
                break;
            }
            let mut complete = true;
            for n in around(c).filter(|n| !w.chunks.contains_key(n)) {
                complete = false;
                if missing.len() < room && !w.pending.contains(&n) && !missing.contains(&n) {
                    missing.push(n);
                }
            }
            if complete && ready.len() < budget {
                ready.push(c);
            }
        }
        if !ready.is_empty() {
            conn.send(Packet::new(s2c::CHUNK_BATCH_START));
            ready.iter().filter_map(|c| self.encoded(dim, *c)).for_each(|l| conn.send_later(l));
            conn.send(Packet::new(s2c::CHUNK_BATCH_FINISHED).varint(ready.len() as i32));
            let p = self.players.get_mut(&id).unwrap();
            p.wanted.retain(|c| !ready.contains(c));
            p.chunks.extend(ready);
            p.batches_in_flight += 1;
        }
        if self.players[&id].gamemode == crate::player::GameMode::Spectator && !self.rules.spectators_generate_chunks {
            return;
        }
        for c in missing {
            self.request_chunk(dim, c);
        }
    }

    /// Sends everything that changed this tick to players that have the chunk.
    fn send_block_changes(&mut self) {
        for w in &mut self.worlds {
            let mut by_section: HashMap<(i32, i32, i32), Vec<(i32, i32, i32)>> = HashMap::default();
            for p in w.changed.drain() {
                by_section.entry((p.0 >> 4, p.1 >> 4, p.2 >> 4)).or_default().push(p);
            }
            for ((sx, sy, sz), list) in by_section {
                let Some(c) = w.chunks.get(&(sx, sz)) else { continue };
                let packet = if let [(x, y, z)] = list[..] {
                    Packet::new(s2c::BLOCK_UPDATE).pos((x, y, z)).varint(c.get(x, y, z) as i32)
                } else {
                    let section = (sx as i64 & 0x3FFFFF) << 42 | (sz as i64 & 0x3FFFFF) << 20 | (sy as i64 & 0xFFFFF);
                    Packet::new(s2c::SECTION_BLOCKS_UPDATE).i64(section).list(list.iter(), |p, &(x, y, z)| {
                        p.varlong((c.get(x, y, z) as i64) << 12 | ((x & 15) << 8 | (z & 15) << 4 | (y & 15)) as i64)
                    })
                };
                let mut out = vec![packet.build()];
                for (x, y, z) in list {
                    let be = c.block_entities.get(&(x, y, z));
                    if let Some((be, nbt)) = be.and_then(|b| Some((b, b.client_nbt()?))) {
                        out.push(Packet::new(s2c::BLOCK_ENTITY_DATA).pos((x, y, z)).varint(be.kind as i32).nbt(&nbt).build());
                    }
                }
                for p in self.players.values().filter(|p| p.body.dim == w.dim && p.chunks.contains(&(sx, sz))) {
                    out.iter().for_each(|b| p.conn.send_bytes(b.clone()));
                }
            }
            for pos in w.relit.drain() {
                w.encoded.remove(&pos);
                let Some(c) = w.chunks.get_mut(&pos) else { continue };
                let changed = std::mem::take(&mut c.light_changed);
                let b = c.write_light(Packet::new(s2c::LIGHT_UPDATE).varint(pos.0).varint(pos.1), changed).build();
                for p in self.players.values().filter(|p| p.body.dim == w.dim && p.chunks.contains(&pos)) {
                    p.conn.send_bytes(b.clone());
                }
            }
        }
    }

    fn unload_chunks(&mut self) {
        let views: Vec<_> = self.players.values().map(|p| (p.body.dim, p.body.chunk(), p.view_distance + KEEP)).collect();
        for i in 0..self.worlds.len() {
            let dim = self.worlds[i].dim;
            let spawn = (self.spawn.0 >> 4, self.spawn.2 >> 4);
            let held = &self.worlds[i].held;
            let gone: HashSet<ChunkPos> = self.worlds[i]
                .chunks
                .keys()
                .filter(|c| !self.worlds[i].forced.contains(c))
                .filter(|c| {
                    !views.iter().any(|v| v.0 == dim && in_view(v.1, **c, v.2))
                        && !(dim == Dim::Overworld && in_view(spawn, **c, 1))
                        && !held.contains_key(c)
                })
                .copied()
                .collect();
            if gone.is_empty() {
                continue;
            }
            crate::light::tick(self, Duration::MAX);
            for &pos in &gone {
                self.store_entities(dim, pos);
            }
            self.save_chunks(dim, gone.clone(), true);
            let w = self.world_mut(dim);
            for pos in gone {
                w.chunks.remove(&pos);
                w.altered.note(pos);
                w.encoded.remove(&pos);
                w.stored_entities.remove(&pos);
            }
            // chunks without portals are only remembered to spare the disk
            if w.portals.len() > 100_000 {
                let crate::world::World { portals, chunks, .. } = w;
                portals.retain(|c, list| !list.is_empty() || chunks.contains_key(c));
            }
        }
    }
    /// Takes the entities out of the world and puts them into their chunk.
    fn store_entities(&mut self, dim: Dim, pos: ChunkPos) {
        let entities = self.unload_entities(dim, pos);
        let w = self.world_mut(dim);
        if let Some(c) = w.chunks.get_mut(&pos) {
            // also if the last save had some that left since: they would be there twice
            c.dirty |= !entities.is_empty() || w.stored_entities.contains(&pos);
            c.entities = entities;
            c.entities_live = false;
        }
    }
    /// Hands changed chunks to the storage, which writes them in the background. Unless `now` is set, chunks whose light
    /// is not up to date wait for the next autosave.
    fn save_chunks(&mut self, dim: Dim, mut chunks: HashSet<ChunkPos>, now: bool) {
        let (storage, time) = (self.storage.clone(), self.game_time);
        let w = self.world_mut(dim);
        chunks.retain(|c| w.chunks.get(c).is_some_and(|c| c.dirty) && (now || !w.unlit.contains_key(c)));
        if chunks.is_empty() {
            return;
        }
        let mut ticks = w.ticks_in(&chunks, time);
        for pos in chunks {
            let entities = self.chunk_entities(dim, pos);
            let w = self.world_mut(dim);
            let Some(c) = w.chunks.get_mut(&pos) else { continue };
            let live = c.entities_live;
            if live {
                (c.entities, c.entities_live) = (entities, false);
            }
            if c.entities.is_empty() {
                w.stored_entities.remove(&pos);
            } else {
                w.stored_entities.insert(pos);
            }
            c.ticks = ticks.remove(&pos).unwrap_or_default();
            let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| storage.save(dim, c)));
            match saved.unwrap_or_else(|_| Err(anyhow::anyhow!("a mistake in the server, please report this"))) {
                Ok(()) => c.dirty = false,
                Err(e) => tracing::error!("could not save chunk {pos:?}: {e:#}"),
            }
            c.ticks.clear();
            if live {
                c.entities.clear();
                c.entities_live = true;
            }
        }
    }
    /// Entities move without touching blocks: chunks that have some now, or had some at the last save, must be saved.
    fn mark_entity_chunks(&mut self, dim: Dim) {
        let w = self.world_mut(dim);
        let now: Vec<ChunkPos> = w.entities.values().map(|e| e.body.chunk()).chain(w.stored_entities.iter().copied()).collect();
        for pos in now {
            if let Some(c) = w.chunks.get_mut(&pos) {
                c.dirty = true;
            }
        }
    }
    fn save_players(&mut self) {
        let ids: Vec<_> = self.players.keys().copied().collect();
        ids.into_iter().for_each(|id| self.attempt("saving a player", |s| s.save_player(id)));
        self.attempt("saving the maps", crate::maps::save);
    }
    /// Writes everything to disk while the game goes on.
    pub fn save_soon(&mut self) {
        self.save_level();
        self.save_players();
        // what is still in it has changed, so it is found again
        self.save_queue.clear();
        for dim in Dim::ALL {
            self.mark_entity_chunks(dim);
            let w = self.world(dim);
            let changed: Vec<_> = w.chunks.values().filter(|c| c.dirty).map(|c| (dim, c.pos)).collect();
            self.save_queue.extend(changed);
        }
    }
    /// Writes everything to disk and waits for it, `false` if some of it failed. Entities stay in the world.
    pub fn save_all(&mut self) -> bool {
        self.attempt("light", |s| crate::light::tick(s, Duration::MAX));
        for dim in Dim::ALL {
            self.mark_entity_chunks(dim);
            self.save_chunks(dim, self.world(dim).chunks.keys().copied().collect(), true);
        }
        self.save_players();
        self.attempt("saving the level", Self::save_level);
        let flushed = self.storage.flush();
        if let Err(e) = &flushed {
            tracing::error!("the world is not saved completely: {e:#}");
        }
        flushed.is_ok()
    }
    /// The last save: also takes all entities out of the world.
    pub(crate) fn save_and_close(&mut self) {
        for dim in Dim::ALL {
            let w = self.world(dim);
            let lost: HashSet<ChunkPos> = w.entities.values().filter(|e| !e.removed).map(|e| e.body.chunk()).collect();
            lost.into_iter().for_each(|c| self.attempt("loading a chunk", |s| s.load_chunk_now(dim, c)));
            let all: Vec<ChunkPos> = self.world(dim).chunks.keys().copied().collect();
            all.into_iter().for_each(|pos| self.attempt("putting away a chunk", |s| s.store_entities(dim, pos)));
        }
        self.save_all();
    }
}

#[cfg(test)]
mod tests;
