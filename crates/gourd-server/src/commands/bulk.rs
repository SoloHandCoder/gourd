//! Filling big areas without treating every block as if somebody had placed it by hand.
//!
//! A plain block in the middle of others of its kind has nobody to tell about its arrival. It is written straight into
//! the chunk; the border of the area still goes the usual way.
use super::world::Area;
use crate::blocks::family::{Family, family};
use crate::server::Server;
use gourd_data::{State, flag, info};
use gourd_world::light::Change;
use gourd_world::{BlockPos, Dim};

/// Below this many blocks it isn't worth it.
const BIG: i64 = 32768;

/// Nothing happens when this block comes or goes, apart from light.
fn plain(st: State) -> bool {
    st == 0 || family(st) == Family::Plain && info(st).fluid == 0 && quiet(st)
}
/// Nobody misses it but its neighbours.
fn quiet(st: State) -> bool {
    let i = info(st);
    !i.is(flag::BLOCK_ENTITY) && !i.is(flag::ANALOG_OUTPUT) && !crate::redstone::reacts(st) && !crate::portals::is_nether_portal(st)
}

/// Fills what lies inside of the border of `area`; the border must be done afterwards. `slowly` changes a block the usual way.
/// Returns how many changed, or `None` if the whole area has to go the usual way.
pub fn fill_inside(s: &mut Server, dim: Dim, area: Area, block: State, mut slowly: impl FnMut(&mut Server, BlockPos) -> bool) -> Option<usize> {
    let inner = Area { min: (area.min.0 + 1, area.min.1 + 1, area.min.2 + 1), max: (area.max.0 - 1, area.max.1 - 1, area.max.2 - 1) };
    let room = inner.min.0 <= inner.max.0 && inner.min.1 <= inner.max.1 && inner.min.2 <= inner.max.2;
    if !room || inner.size() < BIG || !plain(block) {
        return None;
    }
    let (mut n, mut odd) = (0, vec![]);
    let mut seen = vec![];
    for at in inner.chunks() {
        let w = s.world_mut(dim);
        let Some(c) = w.chunks.get_mut(&at) else { continue };
        let within = |min: i32, max: i32, c: i32| min.max(c * 16)..=max.min(c * 16 + 15);
        let (mut dark, before) = (vec![], n);
        for x in within(inner.min.0, inner.max.0, at.0) {
            for z in within(inner.min.2, inner.max.2, at.1) {
                for y in inner.min.1..=inner.max.1 {
                    let old = c.get(x, y, z);
                    if old == block {
                        continue;
                    }
                    if !quiet(old) {
                        odd.push((x, y, z));
                        continue;
                    }
                    c.set(x, y, z, block);
                    dark.extend(Change::new((x, y, z), old, block));
                    n += 1;
                }
            }
        }
        if n == before {
            continue;
        }
        seen.push(at);
        if !dark.is_empty() {
            w.unlit.entry(at).or_default().append(&mut dark);
        }
        w.encoded.remove(&at);
        w.altered.note(at);
        // counted again when somebody asks
        w.updates.forget(at);
        w.habitats.forget(at);
    }
    for p in odd {
        n += slowly(s, p) as usize;
    }
    s.resend_chunks(dim, seen.into_iter());
    Some(n)
}
