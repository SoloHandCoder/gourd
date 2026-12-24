//! Time, chance and shared state.
use crate::rt::{Action, CURRENT_TIMER, act, ask, new_id, rt, subscribe};
use crate::{Outcome, Player};
use gourd_plugin_types::{EventKind, Request};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// A length of time. The game has 20 ticks per second. Make one with [`ticks`], [`seconds`] or [`minutes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ticks(pub u32);
pub fn ticks(n: u32) -> Ticks {
    Ticks(n)
}
/// `seconds(5)` or `seconds(0.5)`.
pub fn seconds(n: impl Into<f64>) -> Ticks {
    Ticks((n.into() * 20.0).round().max(0.0) as u32)
}
pub fn minutes(n: impl Into<f64>) -> Ticks {
    seconds(n.into() * 60.0)
}

/// A timer that was started with [`every`], [`after`] or the like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timer(pub(crate) u32);
impl Timer {
    /// Stops it. Fine to call more than once, and from inside the timer.
    pub fn cancel(self) {
        if CURRENT_TIMER.get() == self.0 {
            CURRENT_TIMER.set(0);
        }
        rt(|r| r.timers.remove(&self.0));
        act(Request::CancelTimer(self.0));
    }
}
fn start(delay: u32, period: u32, f: Action) -> Timer {
    let id = new_id();
    rt(|r| r.timers.insert(id, f));
    act(Request::Timer { id, delay, period });
    Timer(id)
}

/// Runs something again and again, the first time after one interval.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// every(minutes(5), || broadcast("&eRemember to drink water!"));
/// # }
/// ```
pub fn every<R: Outcome>(interval: Ticks, mut f: impl FnMut() -> R + 'static) -> Timer {
    let n = interval.0.max(1);
    start(n, n, Box::new(move || f().into_result()))
}
/// Runs something once, later.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) {
/// after(seconds(3), move || player.message("Boo!"));
/// # }
/// ```
pub fn after<R: Outcome>(delay: Ticks, f: impl FnOnce() -> R + 'static) -> Timer {
    let mut f = Some(f);
    start(delay.0.max(1), 0, Box::new(move || f.take().map_or(Ok(()), |f| f().into_result())))
}
/// Runs something `times` times, counting 0, 1, 2...
pub fn repeat<R: Outcome>(times: u32, interval: Ticks, mut f: impl FnMut(u32) -> R + 'static) -> Timer {
    let mut i = 0;
    every(interval, move || {
        i += 1;
        if i >= times {
            stop_this_timer();
        }
        if i <= times { f(i - 1).into_result() } else { Ok(()) }
    })
}
/// Counts down once per second, starting now: with `countdown(3, ...)` it runs with 3, 2, 1 and 0.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() {
/// countdown(5, |left| {
///     if left > 0 {
///         broadcast(format!("&eStarting in &c{left}"));
///     } else {
///         broadcast("&a&lGo!");
///     }
/// });
/// # }
/// ```
pub fn countdown<R: Outcome>(from: u32, mut f: impl FnMut(u32) -> R + 'static) -> Timer {
    let mut left = from;
    start(
        1,
        20,
        Box::new(move || {
            let now = left;
            match left {
                0 => stop_this_timer(),
                _ => left -= 1,
            }
            f(now).into_result()
        }),
    )
}
/// Inside a timer: don't run it again.
pub fn stop_this_timer() {
    let id = CURRENT_TIMER.get();
    if id != 0 {
        Timer(id).cancel();
    }
}

/// Ticks since the server started.
pub fn server_tick() -> u64 {
    ask(Request::Tick)
}
/// Does the server let in only players with a real account (`online_mode` in `gourd.toml`)? A plugin that lets in players of its
/// own must be as strict then. Only outside of workers.
pub fn online_mode() -> bool {
    ask(Request::OnlineMode)
}
/// How well the server keeps up, and how much memory it uses. Only outside of workers.
///
/// ```no_run
/// # use gourd_plugin::*;
/// let p = performance();
/// broadcast(format!("{:.1} TPS, {:.1} ms per tick, {} MB", p.tps, p.mspt, p.memory >> 20));
/// ```
pub fn performance() -> crate::Performance {
    ask(Request::Performance)
}
/// Seconds since 1970, for things that must survive a restart (daily rewards, bans).
pub fn unix_time() -> u64 {
    ask::<u64>(Request::Now) / 1000
}

/// Time since the server started, exact to a microsecond. Works in workers, too; `std::time::Instant` doesn't work in plugins.
pub fn clock() -> std::time::Duration {
    std::time::Duration::from_micros(crate::rt::clock())
}

pub(crate) fn cooldown(p: Player, name: &str, time: Ticks) -> bool {
    thread_local!(static UNTIL: RefCell<HashMap<(Player, String), u64>> = RefCell::default());
    let now = server_tick();
    UNTIL.with_borrow_mut(|u| {
        if u.len() > 1000 {
            u.retain(|_, t| *t > now);
        }
        let end = u.entry((p, name.to_owned())).or_insert(0);
        let ready = *end <= now;
        if ready {
            *end = now + time.0 as u64;
        }
        ready
    })
}

// ---- chance ----

thread_local!(static SEED: Cell<u64> = const { Cell::new(1) });
pub(crate) fn seed(s: u64) {
    SEED.set(s);
}
/// splitmix64
fn next() -> u64 {
    let s = SEED.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
    SEED.set(s);
    let z = (s ^ s >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ z >> 31
}
/// Ranges [`random`] takes.
pub trait RandomRange {
    type Out;
    #[doc(hidden)]
    fn pick(self) -> Self::Out;
}
macro_rules! int_ranges {
    ($($t:ty),*) => { $(
        impl RandomRange for std::ops::RangeInclusive<$t> {
            type Out = $t;
            fn pick(self) -> $t {
                let (a, b) = (*self.start() as i128, *self.end() as i128);
                if b < a { a as $t } else { (a + (next() as i128) % (b - a + 1)) as $t }
            }
        }
        impl RandomRange for std::ops::Range<$t> {
            type Out = $t;
            fn pick(self) -> $t {
                if self.end <= self.start { self.start } else { (self.start..=self.end - 1).pick() }
            }
        }
    )* };
}
int_ranges!(i32, u8, u32, i64, u64, usize);
impl RandomRange for std::ops::Range<f64> {
    type Out = f64;
    fn pick(self) -> f64 {
        self.start + (next() >> 11) as f64 / (1u64 << 53) as f64 * (self.end - self.start)
    }
}
/// A random number: `random(1..=6)` rolls a die, `random(0.0..1.0)` gives a fraction.
pub fn random<R: RandomRange>(range: R) -> R::Out {
    range.pick()
}
/// True this often: `chance(0.25)` one time in four.
pub fn chance(probability: f64) -> bool {
    random(0.0..1.0) < probability
}
/// A random element, or `None` if the list is empty.
pub fn pick<T>(list: &[T]) -> Option<&T> {
    if list.is_empty() { None } else { list.get(random(0..list.len())) }
}
/// Puts a list in random order.
pub fn shuffle<T>(list: &mut [T]) {
    for i in (1..list.len()).rev() {
        list.swap(i, random(0..=i));
    }
}

// ---- shared state ----

/// A value several handlers can use. Make it in `main` with [`shared`]. It can be copied into as many `move` closures as you
/// like, and all of them see the same value.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// let broken = shared(0);
/// server.on_block_break(move |_| broken.edit(|n| *n += 1));
/// server.command("blocks", move |ctx| ctx.reply(format!("{} blocks broken", broken.get())));
/// # }
/// ```
/// It's lost when the plugin stops. Use [`save`](crate::save) for things to keep.
pub struct Shared<T: 'static>(&'static RefCell<T>);
impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Shared<T> {}
/// Makes a [`Shared`] value.
pub fn shared<T>(value: T) -> Shared<T> {
    Shared(Box::leak(Box::new(RefCell::new(value))))
}
impl<T> Shared<T> {
    /// A copy of the value.
    #[track_caller]
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.0.borrow().clone()
    }
    #[track_caller]
    pub fn set(&self, value: T) {
        *self.0.borrow_mut() = value;
    }
    /// Works on the value in place and returns what the closure returns: `list.edit(|l| l.push(5))`.
    ///
    /// Don't use the same shared value again inside the closure; that panics.
    #[track_caller]
    pub fn edit<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

/// A value for each player, like coins in a round or the team. Make it in `main` with [`per_player`]; forgotten when the
/// player leaves.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(server: &mut Setup) {
/// let kills = per_player(0);
/// server.on_death(move |e| {
///     let Some(killer) = e.killer.and_then(|k| k.as_player()) else { return };
///     kills.edit(killer, |n| *n += 1);
///     killer.action_bar(format!("&c{} kills", kills.get(killer)));
/// });
/// # }
/// ```
pub struct PerPlayer<T: 'static> {
    map: Shared<HashMap<Player, T>>,
    default: Shared<T>,
}
impl<T> Clone for PerPlayer<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for PerPlayer<T> {}
/// Makes a [`PerPlayer`] value; every player starts with `default`.
pub fn per_player<T: Clone + 'static>(default: T) -> PerPlayer<T> {
    let map: Shared<HashMap<Player, T>> = shared(HashMap::new());
    subscribe(EventKind::Quit);
    rt(|r| {
        r.forget.push(Box::new(move |p| {
            map.edit(|m| m.remove(&p));
        }))
    });
    PerPlayer { map, default: shared(default) }
}
impl<T: Clone> PerPlayer<T> {
    #[track_caller]
    pub fn get(&self, p: impl Into<Player>) -> T {
        let v = self.map.edit(|m| m.get(&p.into()).cloned());
        v.unwrap_or_else(|| self.default.get())
    }
    #[track_caller]
    pub fn set(&self, p: impl Into<Player>, value: T) {
        self.map.edit(|m| m.insert(p.into(), value));
    }
    /// Works on the value in place and returns what the closure returns.
    #[track_caller]
    pub fn edit<R>(&self, p: impl Into<Player>, f: impl FnOnce(&mut T) -> R) -> R {
        self.map.edit(|m| f(m.entry(p.into()).or_insert_with(|| self.default.get())))
    }
    /// Back to the default.
    #[track_caller]
    pub fn reset(&self, p: impl Into<Player>) {
        self.map.edit(|m| m.remove(&p.into()));
    }
    /// Everyone back to the default.
    #[track_caller]
    pub fn reset_all(&self) {
        self.map.edit(|m| m.clear());
    }
    /// Players whose value was set or edited.
    #[track_caller]
    pub fn all(&self) -> Vec<(Player, T)> {
        self.map.edit(|m| m.iter().map(|(p, v)| (*p, v.clone())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_stays_in_range() {
        for _ in 0..1000 {
            assert!((1..=6).contains(&random(1..=6)));
            assert!((-3..3).contains(&random(-3..3)));
            assert!((0.0..1.0).contains(&random(0.0..1.0)));
        }
        assert_eq!(random(5..5), 5);
        assert_eq!(pick::<i32>(&[]), None);
        assert_eq!(random(u64::MAX..=u64::MAX), u64::MAX);
    }
    #[test]
    fn time() {
        assert_eq!(seconds(0.5), ticks(10));
        assert_eq!(minutes(2), seconds(120));
    }
}
