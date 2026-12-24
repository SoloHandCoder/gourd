//! How much memory the server and the computer use.
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// Asking the system takes a moment, so an answer is good for a second.
const FRESH: Duration = Duration::from_secs(1);
static LAST: Mutex<Option<(System, Instant)>> = Mutex::new(None);

/// Bytes: used by this server, free on the computer, and all that the computer has.
pub fn now() -> (u64, u64, u64) {
    let me = Pid::from_u32(std::process::id());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let old = last.take();
    let (system, _) = last.insert(match old {
        Some((s, t)) if t.elapsed() < FRESH => (s, t),
        old => {
            let mut s = old.map_or_else(System::new, |o| o.0);
            s.refresh_memory();
            s.refresh_processes_specifics(ProcessesToUpdate::Some(&[me]), true, ProcessRefreshKind::nothing().with_memory().without_tasks());
            (s, Instant::now())
        }
    });
    (system.process(me).map_or(0, |p| p.memory()), system.available_memory(), system.total_memory())
}
