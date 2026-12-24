//! Where the time of a tick goes. Set `GOURD_PROFILE=file` and every tick adds a line to that file:
//! `tick wall cpu chunks entities phase:wall:cpu...`, times in microseconds. `cpu` is what the game thread itself worked; other programs that
//! want the processor make `wall` longer but not `cpu`. See docs/SPEED.md.
use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Profile(Option<Box<Log>>);
struct Log {
    out: BufWriter<File>,
    start: Stamp,
    last: Stamp,
    phases: Vec<(&'static str, Duration, Duration)>,
}
#[derive(Clone, Copy)]
struct Stamp(Instant, Duration);
impl Stamp {
    fn now() -> Self {
        Self(Instant::now(), cpu())
    }
}

#[cfg(target_os = "linux")]
fn cpu() -> Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}
#[cfg(not(target_os = "linux"))]
fn cpu() -> Duration {
    Duration::ZERO
}

impl Profile {
    pub fn from_env() -> Self {
        let Some(path) = std::env::var_os("GOURD_PROFILE") else { return Self(None) };
        match File::create(&path) {
            Ok(f) => {
                let now = Stamp::now();
                Self(Some(Box::new(Log { out: BufWriter::new(f), start: now, last: now, phases: vec![] })))
            }
            Err(e) => {
                tracing::warn!("can't write {}: {e}", path.display());
                Self(None)
            }
        }
    }
    pub(crate) fn begin(&mut self) {
        if let Some(l) = &mut self.0 {
            l.start = Stamp::now();
            l.last = l.start;
        }
    }
    /// Everything since the last call belongs to `phase`.
    pub(crate) fn mark(&mut self, phase: &'static str) {
        if let Some(l) = &mut self.0 {
            let now = Stamp::now();
            l.phases.push((phase, now.0 - l.last.0, now.1.saturating_sub(l.last.1)));
            l.last = now;
        }
    }
    pub(crate) fn end(&mut self, tick: u64, worlds: &[crate::world::World]) {
        let Some(l) = &mut self.0 else { return };
        let (chunks, entities) = worlds.iter().fold((0, 0), |n, w| (n.0 + w.chunks.len(), n.1 + w.entities.len()));
        let _ = write!(l.out, "{tick} {} {} {chunks} {entities}", (l.last.0 - l.start.0).as_micros(), l.last.1.saturating_sub(l.start.1).as_micros());
        for (name, wall, cpu) in l.phases.drain(..).filter(|p| p.1.as_micros() > 0) {
            let _ = write!(l.out, " {name}:{}:{}", wall.as_micros(), cpu.as_micros());
        }
        let _ = writeln!(l.out);
        if tick % 20 == 0 {
            let _ = l.out.flush();
        }
    }
}
