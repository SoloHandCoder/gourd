//! How much of the computer the server uses.
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const EVERY: Duration = Duration::from_secs(1);
/// How far back the graphs go.
pub const SPAN: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub at: Instant,
    /// Percent of the whole computer, like in the task manager: all processor cores together are 100.
    pub cpu: f32,
    /// Bytes.
    pub memory: u64,
}

pub struct Usage {
    system: System,
    cores: usize,
    process: Option<u32>,
    looked: Option<Instant>,
    /// Of the last start of the server, oldest first. Stays when the server stops.
    pub samples: VecDeque<Sample>,
    pub most_memory: u64,
}

impl Default for Usage {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self { system: System::new(), cores, process: None, looked: None, samples: VecDeque::new(), most_memory: 0 }
    }
}

impl Usage {
    /// Looks once a second. Call it often, with the number of the server's process while there is one.
    pub fn poll(&mut self, process: Option<u32>) {
        let Some(id) = process else { return self.process = None };
        if self.process != process {
            (self.process, self.looked, self.most_memory) = (process, None, 0);
            self.samples.clear();
            self.system = System::new();
            self.system.refresh_memory();
        }
        if self.looked.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        // the use of the processor is what was used since the last look, so the first one knows nothing
        let first = self.looked.is_none();
        self.looked = Some(Instant::now());
        let pid = Pid::from_u32(id);
        let what = ProcessRefreshKind::nothing().with_cpu().with_memory().without_tasks();
        self.system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, what);
        let Some(p) = self.system.process(pid).filter(|_| !first) else { return };
        let sample = Sample { at: Instant::now(), cpu: (p.cpu_usage() / self.cores as f32).clamp(0.0, 100.0), memory: p.memory() };
        self.most_memory = self.most_memory.max(sample.memory);
        self.samples.push_back(sample);
        while self.samples.front().is_some_and(|s| s.at.elapsed() > SPAN) {
            self.samples.pop_front();
        }
    }

    /// Bytes that the computer has.
    pub fn installed_memory(&self) -> u64 {
        self.system.total_memory()
    }
    pub fn cores(&self) -> usize {
        self.cores
    }
}

/// `850 MB` or `1.62 GB`, counted like the task manager does.
pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / (1 << 20) as f64;
    if mb < 1000.0 { format!("{mb:.0} MB") } else { format!("{:.2} GB", mb / 1024.0) }
}

/// `4 s`, `3 min 20 s` or `2 h 5 min`.
pub fn duration(t: Duration) -> String {
    let s = t.as_secs();
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, s / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_readable() {
        assert_eq!([0, 850 << 20, 1660 << 20].map(size), ["0 MB", "850 MB", "1.62 GB"]);
        assert_eq!([4, 200, 7500].map(|s| duration(Duration::from_secs(s))), ["4 s", "3 min 20 s", "2 h 5 min"]);
    }

    #[test]
    fn sees_a_busy_process() {
        let mut u = Usage::default();
        let me = Some(std::process::id());
        let ballast = std::hint::black_box(vec![1u8; 64 << 20]);
        let began = Instant::now();
        while u.samples.len() < 2 {
            assert!(began.elapsed() < Duration::from_secs(30));
            u.poll(me);
            std::hint::black_box((0..200_000u64).fold(0, |a: u64, b| a.wrapping_mul(31) ^ b));
        }
        let s = u.samples[1];
        // one busy thread is at most one core, however many there are; the other tests may run beside it
        assert!(s.cpu > 0.5 && s.cpu <= 100.0, "{s:?}");
        assert!(s.memory > ballast.len() as u64 && s.memory < u.installed_memory(), "{s:?}");
        assert!(u.most_memory >= s.memory);
        // what was seen stays after the end, and a new process starts anew
        u.poll(None);
        assert_eq!(u.samples.len(), 2);
        u.poll(me);
        assert!(u.samples.is_empty());
    }
}
