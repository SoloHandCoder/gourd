//! With a shell script in place of Java and the official server.
use super::*;
use gourd_data::DATA_VERSION;
use gourd_protocol::{Nbt, compound};
use gourd_world::Dim;
use gourd_world::region::Region;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A folder with an old world in it, and what an official server would make of it.
struct Place {
    dir: PathBuf,
    config: Config,
}
impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Place {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gourd-upgrade {name} Größe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let world = dir.join("world");
        let config = Config { world_dir: world.to_string_lossy().into_owned(), world_type: "flat".into(), ..Config::default() };
        let l = level::open(&mut config.clone()).unwrap();
        l.storage.save(Dim::Overworld, &l.generator.generate(Dim::Overworld, (0, 0))).unwrap();
        let save = |version: i32| {
            let mut data = l.saved.clone();
            data.set("DataVersion", version);
            data.set("version", 19133);
            data.set("Version", compound! { "Id" => version, "Name" => "1.20.4", "Series" => "main" });
            l.storage.write_file("level.dat", compound! { "Data" => data }).unwrap();
            l.storage.flush().unwrap();
        };
        save(DATA_VERSION);
        fs::copy(world.join("level.dat"), dir.join("new.dat")).unwrap();
        save(DATA_VERSION - 100);
        fs::create_dir(world.join("datapacks")).unwrap();
        fs::write(world.join("datapacks/mine"), "kept").unwrap();
        Self { dir, config }
    }
    fn world(&self) -> PathBuf {
        self.dir.join("world")
    }
    /// `does` is what the script does when it is started as the server.
    fn java(&self, does: &str) -> PathBuf {
        let path = self.dir.join("java");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = -version ]; then echo 'openjdk version \"25.0.1\" 64-Bit' >&2; exit; fi\n\
             case \"$*\" in *Convert)\nwhile read -r kind file && [ -n \"$kind\" ]; do\n\
             case $file in *bad*) echo 'failed badly';; *) echo done;; esac\ndone\necho end; exit;; esac\n{does}\n"
        );
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    fn good(&self) -> String {
        format!(
            "grep -q eula=true eula.txt || exit 1\ngrep -q 127.0.0.1 server.properties || exit 1\necho '[1] [main/INFO]: Upgrading blocks'\n\
             echo '[1] [main/INFO]: 50% completed (1 / 2 chunks)...'\ncp '{}/new.dat' world/level.dat\n\
             echo '[1] [main/INFO]: World optimization finished after 1 seconds'\nread x\n[ \"$x\" = stop ]",
            self.dir.display()
        )
    }
    fn plan(&self) -> Plan {
        let old = level::open(&mut self.config.clone()).err().unwrap().downcast::<Outdated>().unwrap();
        Plan::new(&old).unwrap()
    }
    fn run(&self, does: &str, cancel: &Arc<AtomicBool>, tell: Tell) -> Result<Done> {
        let plan = Plan { java: Some(self.java(does)), ..self.plan() };
        plan.run_with(&self.config, cancel, tell, &|_| Ok(b"jar".to_vec()), "http://127.0.0.1:1/")
    }
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        names.retain(|n| !["java", "new.dat", LOG].contains(&n.as_str()));
        names.sort();
        names
    }
    /// The files of the world, but for the one that only says who has it open.
    fn content(&self, world: &str) -> Vec<(PathBuf, Vec<u8>)> {
        let mut all = vec![];
        let mut open = vec![self.dir.join(world)];
        while let Some(d) = open.pop() {
            for p in fs::read_dir(d).unwrap().map(|e| e.unwrap().path()) {
                if p.is_dir() {
                    open.push(p);
                } else if !p.ends_with(files::SESSION) {
                    all.push((p.strip_prefix(self.dir.join(world)).unwrap().to_owned(), fs::read(&p).unwrap()));
                }
            }
        }
        all.sort();
        all
    }
}
fn never() -> Arc<AtomicBool> {
    Arc::default()
}

#[test]
fn upgrades_a_copy_and_keeps_the_old_world() {
    let p = Place::new("good");
    // an earlier backup is not touched
    fs::create_dir(p.dir.join("world-backup-1.20.4")).unwrap();
    let before = p.content("world");
    let said = Mutex::new(vec![]);
    let tell = |s| {
        said.lock().unwrap().push(if let Progress::Step(n, _) = s {
            n as u32 * 1000
        } else if let Progress::Percent(p) = s {
            p
        } else {
            0
        })
    };
    let done = p.run(&p.good(), &never(), &tell).unwrap();
    assert_eq!((done.backup.file_name().unwrap().to_str(), done.lost), (Some("world-backup-1.20.4-2"), 0));
    assert_eq!(p.names(), ["world", "world-backup-1.20.4", "world-backup-1.20.4-2"]);
    assert!(p.content("world-backup-1.20.4-2") == before);
    let mut said = said.into_inner().unwrap();
    // how many steps the copying has depends on the order of the files
    let copied = said.iter().position(|s| *s == 3000).unwrap() + 1..said.iter().position(|s| *s == 4000).unwrap();
    let copied: Vec<u32> = said.drain(copied).collect();
    assert!(copied.is_sorted() && copied.last() == Some(&100), "{copied:?}");
    assert_eq!(said, [1000, 2000, 3000, 4000, 57, 96, 5000, 6000]);
    // the rest came along, and the server opens it
    assert_eq!(fs::read(p.world().join("datapacks/mine")).unwrap(), b"kept");
    level::open(&mut p.config.clone()).unwrap();
}

#[test]
fn failures_leave_everything_as_it_was() {
    let p = Place::new("bad");
    let before = p.content("world");
    let half = "echo half > world/level.dat\n";
    let cases = [
        ("exit 3".to_owned(), "it said nothing"),
        (format!("{half}echo '[1] [main/ERROR]: Boom'"), "Boom."),
        (format!("{half}echo java.lang.OutOfMemoryError: heap >&2; exit 1"), "OutOfMemoryError"),
        // claims to be done, but the world is no good
        (format!("{half}echo '[1] [main/INFO]: World optimization finished after 1 seconds'"), "is done, but level.dat"),
    ];
    for (does, expected) in cases {
        let e = format!("{:#}", p.run(&does, &never(), &|_| {}).err().unwrap());
        assert!(e.contains(expected), "{e}");
        assert_eq!(p.names(), ["world"]);
        assert!(p.content("world") == before);
    }
    // without internet, and without a Java
    let plan = Plan { java: None, ..p.plan() };
    let e = plan.run_with(&p.config, &never(), &|_| {}, &|_| Ok(vec![]), "http://127.0.0.1:1/").err().unwrap().to_string();
    assert!(e.contains("Java can't be downloaded") && e.contains("127.0.0.1:1 can't be reached"), "{e}");
    let plan = Plan { free: Some(1000), ..p.plan() };
    assert!(plan.run(&p.config, &never(), &|_| {}).err().unwrap().to_string().contains("not enough free space"));
    // somebody plays in it
    let open = gourd_world::anvil::lock_session(&p.world().join(files::SESSION)).unwrap();
    let plan = Plan {
        world: p.world(),
        from: "1".into(),
        parts: 0,
        backup: p.dir.join("b"),
        bytes: 1,
        free: None,
        java: Some("java".into()),
        apart: vec![],
    };
    assert!(plan.run(&p.config, &never(), &|_| {}).err().unwrap().to_string().contains("open in another"));
    drop(open);
    assert_eq!(p.names(), ["world"]);
    assert!(p.content("world") == before);
}

#[test]
fn data_packs_that_do_not_load_are_left_out() {
    let p = Place::new("packs");
    let does = format!("case \"$*\" in *safeMode*) ;; *) echo '[1] [main/WARN]: Failed to load datapacks, sorry'; exit;; esac\n{}", p.good());
    p.run(&does, &never(), &|_| {}).unwrap();
    level::open(&mut p.config.clone()).unwrap();
}

fn runs(pid: &str) -> bool {
    // a program that ended but wasn't waited for is still listed
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
        || !Path::new("/proc/self").exists() && std::process::Command::new("kill").args(["-0", pid]).status().unwrap().success()
}

#[test]
fn cancelling_ends_java_too() {
    let p = Place::new("cancel");
    let before = p.content("world");
    let cancel = never();
    let pid = p.dir.join("pid");
    let does =
        format!("echo $$ > '{}'\necho x > world/level.dat\necho '[1] [main/INFO]: 7% completed (7 / 100 chunks)...'\nexec sleep 100", pid.display());
    let began = Instant::now();
    let step = std::cell::Cell::new(0);
    let stop = |s| match s {
        Progress::Step(n, _) => step.set(n),
        Progress::Percent(_) if step.get() == 4 => cancel.store(true, Ordering::Relaxed),
        _ => {}
    };
    let e = p.run(&does, &cancel, &stop).err().unwrap().to_string();
    assert!(e.contains("cancelled") && began.elapsed() < Duration::from_secs(20), "{e}");
    assert!(!runs(fs::read_to_string(&pid).unwrap().trim()));
    fs::remove_file(pid).unwrap();
    assert_eq!(p.names(), ["world"]);
    assert!(p.content("world") == before);
}

/// Every state that a power loss can leave.
#[test]
fn recovers_from_being_cut_off() {
    let p = Place::new("cut");
    let (work, backup) = (p.dir.join("world-upgrading"), p.dir.join("world-backup-1.20.4"));
    let before = p.content("world");
    let begin = |finished: bool| {
        fs::create_dir_all(work.join("server")).unwrap();
        fs::write(work.join(LOCK), "").unwrap();
        files::copy(&p.world(), &work.join("server/world"), 1, &never(), &|_| {}).unwrap();
        fs::write(work.join("server/world/level.dat"), "new").unwrap();
        if finished {
            fs::write(work.join(FINISHED), "world-backup-1.20.4").unwrap();
        }
    };
    for finished in [false, true] {
        begin(finished);
        recover(&p.world()).unwrap();
        assert_eq!(p.names(), ["world"]);
        assert!(p.content("world") == before);
    }
    // between the two renames
    begin(true);
    fs::rename(p.world(), &backup).unwrap();
    // still busy
    let busy = File::open(work.join(LOCK)).unwrap();
    busy.try_lock().unwrap();
    assert!(recover(&p.world()).unwrap_err().to_string().contains("being upgraded"));
    drop(busy);
    recover(&p.world()).unwrap();
    assert_eq!(p.names(), ["world", "world-backup-1.20.4"]);
    assert_eq!(fs::read(p.world().join("level.dat")).unwrap(), b"new");
    assert!(p.content("world-backup-1.20.4") == before);
    // after both
    fs::create_dir(&work).unwrap();
    fs::write(work.join(LOCK), "").unwrap();
    fs::write(work.join(FINISHED), "world-backup-1.20.4").unwrap();
    recover(&p.world()).unwrap();
    assert_eq!(p.names(), ["world", "world-backup-1.20.4"]);
    // a folder of somebody else with this name is left alone
    fs::create_dir(&work).unwrap();
    fs::write(work.join("holiday.jpg"), "").unwrap();
    recover(&p.world()).unwrap();
    assert!(work.join("holiday.jpg").exists());
}

#[test]
fn worlds_behind_links() {
    let p = Place::new("link");
    fs::create_dir(p.dir.join("elsewhere")).unwrap();
    fs::rename(p.world(), p.dir.join("elsewhere/w")).unwrap();
    std::os::unix::fs::symlink("elsewhere/w", p.world()).unwrap();
    let done = p.run(&p.good(), &never(), &|_| {}).unwrap();
    assert_eq!(done.backup, p.dir.join("elsewhere/w-backup-1.20.4"));
    assert!(p.world().is_symlink());
    level::open(&mut p.config.clone()).unwrap();
}

/// Old singleplayer worlds without a file for the player.
#[test]
fn the_player_of_a_singleplayer_world_gets_a_file() {
    let p = Place::new("player");
    let storage = gourd_world::Anvil::open(p.world()).unwrap();
    use gourd_world::Storage;
    let mut data = storage.read_file("level.dat").unwrap().unwrap().get("Data").unwrap().clone();
    data.set("Player", compound! { "UUIDMost" => 0x0123456789abcdefi64, "UUIDLeast" => -2i64, "XpLevel" => 7 });
    storage.write_file("level.dat", compound! { "Data" => data }).unwrap();
    storage.flush().unwrap();
    drop(storage);
    p.run(&p.good(), &never(), &|_| {}).unwrap();
    let name = "playerdata/01234567-89ab-cdef-ffff-fffffffffffe.dat";
    let n = gourd_world::Anvil::open(p.world()).unwrap().read_file(name).unwrap().unwrap();
    assert_eq!(n.get("XpLevel").and_then(Nbt::as_i64), Some(7));
}

#[test]
fn finishes_what_the_official_server_leaves_for_later() {
    let p = Place::new("rest");
    let region = |world: &str| p.dir.join(world).join("dimensions/minecraft/overworld/region/r.0.0.mca");
    // what the conversion makes of a chunk where somebody was
    let half = compound! {
        "DataVersion" => DATA_VERSION, "status" => "minecraft:noise_biomes",
        "retrogen" => compound! { "target_status" => "minecraft:full" }
    };
    let whole = compound! { "DataVersion" => DATA_VERSION, "status" => "minecraft:full" };
    for (file, chunk) in [(region("world"), half), (p.dir.join("whole.mca"), whole)] {
        let mut r = Region::open(&file, true).unwrap().unwrap();
        for pos in [(0, 0), (0, 1), (1, 0), (1, 1), (5, 5)] {
            r.write(pos, Region::pack(&chunk.write_file()).unwrap()).unwrap();
        }
        r.commit().unwrap();
    }
    let players = p.world().join("players/data");
    fs::create_dir_all(&players).unwrap();
    for name in ["good", "bad"] {
        fs::write(players.join(format!("{name}.dat")), "old").unwrap();
    }
    let does = format!(
        "case \"$*\" in\n*forceUpgrade*)\n{}\n;;\n\
         *)\necho '[1] [main/INFO]: Done (1s)! For help'\nwhile read -r line; do\necho \"$line\" >> '{dir}/said'\n\
         case $line in *'if loaded'*) echo '[1] [main/INFO]: System chat: Test passed';;\n\
         stop) cp '{dir}/whole.mca' world/dimensions/minecraft/overworld/region/r.0.0.mca; exit;; esac\ndone;;\nesac",
        p.good(),
        dir = p.dir.display()
    );
    let done = p.run(&does, &never(), &|_| {}).unwrap();
    assert_eq!(done.lost, 1);
    assert!(p.world().join("players/data/good.dat").exists());
    assert!(!p.world().join("players/data/bad.dat").exists());
    let said = fs::read_to_string(p.dir.join("said")).unwrap();
    let said: Vec<&str> = said.lines().filter(|l| !l.contains("if loaded")).collect();
    let load = |what: &str, area: &str| format!("execute in minecraft:overworld run forceload {what} {area}");
    let (square, single) = ("0 0 16 16", "80 80 80 80");
    let expected = ["tick freeze".into(), load("add", square), load("add", single), load("remove", square), load("remove", single), "stop".into()];
    assert_eq!(said, expected);
}
