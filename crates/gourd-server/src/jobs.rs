//! Threads for work around chunks that the tick must not wait for: loading, generating, encoding for clients.
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Condvar, LazyLock, Mutex};

type Job = Box<dyn FnOnce() + Send>;
#[derive(Default)]
struct Jobs {
    /// Quick ones that somebody waits for, and the rest.
    queues: Mutex<[VecDeque<Job>; 2]>,
    ready: Condvar,
}

static JOBS: LazyLock<Jobs> = LazyLock::new(|| {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1));
    for i in 0..threads {
        std::thread::Builder::new().name(format!("chunks {i}")).spawn(run).expect("threads can be started");
    }
    Jobs::default()
});

fn run() {
    // the tick goes first when there are fewer cores than work; not being allowed to say so does no harm
    #[cfg(target_os = "linux")]
    let _ = rustix::process::setpriority_process(None, 10);
    loop {
        let mut queues = JOBS.queues.lock().unwrap();
        let job = loop {
            let [quick, slow] = &mut *queues;
            match quick.pop_front().or_else(|| slow.pop_front()) {
                Some(job) => break job,
                None => queues = JOBS.ready.wait(queues).unwrap(),
            }
        };
        drop(queues);
        if catch_unwind(AssertUnwindSafe(job)).is_err() {
            tracing::error!("work on a chunk failed, please report this");
        }
    }
}

/// Runs something short before all long jobs.
pub fn quick(job: impl FnOnce() + Send + 'static) {
    push(0, Box::new(job));
}
pub fn slow(job: impl FnOnce() + Send + 'static) {
    push(1, Box::new(job));
}
fn push(queue: usize, job: Job) {
    JOBS.queues.lock().unwrap()[queue].push_back(job);
    JOBS.ready.notify_one();
}
