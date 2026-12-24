//! Outdated worlds, with a stand-in for the server.
mod common;
use common::{fake, folder};
use gourd_launcher::install::Folder;
use gourd_launcher::plain;
use gourd_launcher::server::{Server, State};
use gourd_launcher::upgrade::{Plan, run};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// A folder with a server and an old world.
fn place() -> (TempDir, Folder) {
    let (dir, folder) = folder();
    std::fs::write(folder.server(), fake("old", "1.0.0")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(folder.server(), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(folder.path.join("old"), "").unwrap();
    (dir, folder)
}
fn start(folder: &Folder) -> State {
    let mut server = Server::new(folder.clone(), Arc::new(|| {}));
    server.start();
    let began = Instant::now();
    while server.is_active() {
        assert!(began.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
        server.poll();
    }
    server.state.clone()
}

#[test]
fn an_outdated_world_is_upgraded() {
    let (_dir, folder) = place();
    assert_eq!(start(&folder), State::Outdated);
    let plan = Plan::load(&folder).unwrap().unwrap();
    assert_eq!((&*plan.world, &*plan.from, &*plan.to, plan.java, plan.problem), ("old", "1.20.4", "26.4.1", true, None));
    let seen = Mutex::new(vec![]);
    let said = run(&folder, &AtomicBool::new(false), &|step, percent| seen.lock().unwrap().push((step, percent))).unwrap();
    assert_eq!(seen.into_inner().unwrap(), [(1, 0), (1, 50), (4, 0), (4, 7), (6, 0)]);
    assert_eq!(said, ["Careful: 2 chunks", "The world is upgraded"]);
    assert!(folder.path.join("old-backup-1.20.4").exists());
    assert_eq!(start(&folder), State::Stopped);
    assert!(Plan::load(&folder).unwrap().is_none());
}

#[test]
fn a_failed_upgrade_says_why() {
    let (_dir, folder) = place();
    std::fs::write(folder.path.join("broken"), "").unwrap();
    let why = plain(&run(&folder, &AtomicBool::new(false), &|_, _| {}).unwrap_err());
    assert_eq!(why, "The disk is full. Your world was not changed.");
    assert_eq!(start(&folder), State::Outdated);
}

#[test]
fn a_cancelled_upgrade_may_clean_up() {
    let (_dir, folder) = place();
    std::fs::write(folder.path.join("slow"), "").unwrap();
    let cancel = AtomicBool::new(false);
    let stop = |step, percent| {
        if (step, percent) == (4, 7) {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    assert!(plain(&run(&folder, &cancel, &stop).unwrap_err()).contains("cancelled"));
    assert!(folder.path.join("cleaned").exists() && folder.path.join("old").exists());
}
