//! Loading, generating, saving and streaming chunks.
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::Packet;
use gourd_world::{Chunk, ChunkPos, Dim};
use std::collections::{HashMap, HashSet};

/// Chunks out to this many beyond the view distance stay loaded.
const KEEP: i32 = 2;

fn in_view(center: ChunkPos, c: ChunkPos, dist: i32) -> bool {
    (c.0 - center.0).abs() <= dist && (c.1 - center.1).abs() <= dist
}
/// Every chunk within `dist`, nearest first.
pub fn area(center: ChunkPos, dist: i32) -> Vec<ChunkPos> {
    let mut v: Vec<ChunkPos> = (-dist..=dist).flat_map(|x| (-dist..=dist).map(move |z| (center.0 + x, center.1 + z))).collect();
    v.sort_by_key(|c| (c.0 - center.0).pow(2) + (c.1 - center.1).pow(2));
    v
}

impl Server {
    /// Starts loading a chunk in the background unless it is loaded or on its way.
    pub fn request_chunk(&mut self, dim: Dim, pos: ChunkPos) {
        let w = self.world_mut(dim);
        if w.chunks.contains_key(&pos) || !w.pending.insert(pos) {
            return;
        }
        let (tx, storage, generator) = (self.chunk_tx.clone(), self.storage.clone(), self.generator.clone());
        let animals = self.config.spawn_mobs;
        rayon::spawn(move || {
            let c = storage.load(dim, pos).unwrap_or_else(|e| {
                tracing::error!("chunk {pos:?} in {} is damaged, regenerating: {e:#}", dim.name());
                None
            });
            let _ = tx.send(c.unwrap_or_else(|| {
                let mut c = generator.generate(dim, pos);
                if animals {
                    crate::mobs::populate(&mut c);
                }
                c
            }));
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
        let entities = std::mem::take(&mut c.entities);
        let w = self.world_mut(dim);
        w.pending.remove(&pos);
        w.chunks.insert(pos, c);
        self.load_entities(dim, pos, entities);
    }

    pub fn tick_chunks(&mut self) {
        while let Ok(c) = self.chunk_rx.try_recv() {
            self.add_chunk(c);
        }
        let ids: Vec<_> = self.players.keys().copied().collect();
        for id in ids {
            self.stream_chunks(id);
        }
        self.send_block_changes();
        if self.tick % 100 == 0 {
            self.unload_chunks();
        }
        if self.tick % 6000 == 5999 {
            self.save_all();
        }
    }

    fn stream_chunks(&mut self, id: i32) {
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
        let window: Vec<ChunkPos> = p.wanted.iter().take(64).copied().collect();
        let (conn, budget) = (p.conn.clone(), (p.chunk_rate.ceil() as usize).clamp(1, 64));
        let w = self.world(dim);
        let ready: Vec<ChunkPos> = window.iter().filter(|c| w.chunks.contains_key(c)).take(budget).copied().collect();
        if !ready.is_empty() {
            use rayon::prelude::*;
            let packets: Vec<_> = ready.par_iter().map(|c| w.chunks[c].to_packet().build()).collect();
            conn.send(Packet::new(s2c::CHUNK_BATCH_START));
            packets.into_iter().for_each(|b| conn.send_bytes(b));
            conn.send(Packet::new(s2c::CHUNK_BATCH_FINISHED).varint(ready.len() as i32));
            let p = self.players.get_mut(&id).unwrap();
            p.wanted.retain(|c| !ready.contains(c));
            p.chunks.extend(ready);
            p.batches_in_flight += 1;
        }
        for c in window {
            self.request_chunk(dim, c);
        }
    }

    /// Sends everything that changed this tick to players that have the chunk.
    fn send_block_changes(&mut self) {
        for w in &mut self.worlds {
            let mut by_section: HashMap<(i32, i32, i32), Vec<(i32, i32, i32)>> = HashMap::new();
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
                    if let Some(be) = c.block_entities.get(&(x, y, z)) {
                        out.push(Packet::new(s2c::BLOCK_ENTITY_DATA).pos((x, y, z)).varint(be.kind as i32).nbt(&be.nbt).build());
                    }
                }
                for p in self.players.values().filter(|p| p.body.dim == w.dim && p.chunks.contains(&(sx, sz))) {
                    out.iter().for_each(|b| p.conn.send_bytes(b.clone()));
                }
            }
            for pos in w.relit.drain() {
                let Some(c) = w.chunks.get(&pos) else { continue };
                let b = c.write_light(Packet::new(s2c::LIGHT_UPDATE).varint(pos.0).varint(pos.1)).build();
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
            let gone: HashSet<ChunkPos> = self.worlds[i]
                .chunks
                .keys()
                .filter(|c| !views.iter().any(|v| v.0 == dim && in_view(v.1, **c, v.2)) && !(dim == Dim::Overworld && in_view(spawn, **c, 1)))
                .copied()
                .collect();
            for pos in gone {
                let entities = self.unload_entities(dim, pos);
                let mut c = self.worlds[i].chunks.remove(&pos).unwrap();
                c.dirty |= !entities.is_empty();
                c.entities = entities;
                self.save_chunk(c);
            }
        }
    }
    fn save_chunk(&self, c: Chunk) {
        // Written on this thread so a chunk can never be loaded again before its save finished.
        if c.dirty
            && let Err(e) = self.storage.save(c.dim, &c)
        {
            tracing::error!("could not save chunk {:?}: {e:#}", c.pos);
        }
    }
    /// Writes all chunks and players to disk.
    pub fn save_all(&mut self) {
        for w in &mut self.worlds {
            for c in w.chunks.values_mut().filter(|c| c.dirty) {
                match self.storage.save(w.dim, c) {
                    Ok(()) => c.dirty = false,
                    Err(e) => tracing::error!("could not save chunk {:?}: {e:#}", c.pos),
                }
            }
        }
        let ids: Vec<_> = self.players.keys().copied().collect();
        ids.into_iter().for_each(|id| self.save_player(id));
    }
}
