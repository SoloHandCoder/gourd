//! How fast the game runs: `/tick`. Players move at any speed, everything else can be stopped, stepped and sped up.
use crate::server::Server;
use gourd_data::packet::play_s2c as s2c;
use gourd_protocol::Packet;
use std::time::{Duration, Instant};

pub struct TickRate {
    /// Ticks per second.
    pub rate: f32,
    pub frozen: bool,
    /// Ticks to run although it is frozen.
    pub steps: i32,
    sprint: Option<Sprint>,
}
/// Running as fast as possible.
struct Sprint {
    total: i32,
    left: i32,
    start: Instant,
    was_frozen: bool,
}
impl Default for TickRate {
    fn default() -> Self {
        Self { rate: 20.0, frozen: false, steps: 0, sprint: None }
    }
}
impl TickRate {
    /// Time from one tick to the next.
    pub fn length(&self) -> Duration {
        Duration::from_secs_f32(1.0 / self.rate.clamp(1.0, 10000.0))
    }
    pub fn sprinting(&self) -> bool {
        self.sprint.is_some()
    }
    pub(crate) fn packets(&self) -> [Packet; 2] {
        [Packet::new(s2c::TICKING_STATE).f32(self.rate).bool(self.frozen), Packet::new(s2c::TICKING_STEP).varint(self.steps)]
    }
    /// False while the world stands still.
    pub(crate) fn runs(&self) -> bool {
        !self.frozen || self.steps > 0
    }
    /// Starts a tick; false if the world stands still.
    pub(crate) fn begin(&mut self) -> bool {
        let runs = self.runs();
        self.steps -= (self.steps > 0) as i32;
        runs
    }
}
impl Server {
    /// Tells the clients after a change.
    pub fn send_tick_rate(&self) {
        self.ticking.packets().into_iter().for_each(|p| self.broadcast(p));
    }
    /// Runs this many ticks without a pause.
    pub fn sprint(&mut self, ticks: i32) {
        let t = &mut self.ticking;
        let was_frozen = t.sprint.as_ref().map_or(t.frozen, |s| s.was_frozen);
        t.sprint = Some(Sprint { total: ticks, left: ticks, start: Instant::now(), was_frozen });
        t.frozen = false;
        self.send_tick_rate();
    }
    /// Ends a sprint; returns ticks per second and milliseconds per tick.
    pub fn stop_sprint(&mut self) -> Option<(i32, f64)> {
        let s = self.ticking.sprint.take()?;
        self.ticking.frozen = s.was_frozen;
        self.send_tick_rate();
        let (ticks, ms) = ((s.total - s.left) as f64, (s.start.elapsed().as_secs_f64() * 1000.0).max(1e-6));
        Some(((ticks * 1000.0 / ms) as i32, if ticks == 0.0 { self.ticking.length().as_secs_f64() * 1000.0 } else { ms / ticks }))
    }
    /// Counts a finished tick of a sprint, and reports when it is over.
    pub(crate) fn count_sprint(&mut self) {
        let Some(s) = &mut self.ticking.sprint else { return };
        s.left -= 1;
        if s.left <= 0
            && let Some(r) = self.stop_sprint()
        {
            crate::commands::sprint_report(self, r);
        }
    }
}

/// The clock behind day and night, see `Server::day_time`.
pub struct Clock {
    pub paused: bool,
    /// Ticks per tick.
    pub rate: f32,
    /// What is left of a tick at rates that aren't whole.
    pub part: f32,
}
impl Default for Clock {
    fn default() -> Self {
        Self { paused: false, rate: 1.0, part: 0.0 }
    }
}
impl Clock {
    /// By how many ticks the time moves now.
    pub fn advance(&mut self) -> u64 {
        if self.paused {
            return 0;
        }
        self.part += self.rate;
        let whole = self.part.floor();
        self.part -= whole;
        whole as u64
    }
}
