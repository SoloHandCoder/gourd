//! Brings worlds of older versions up to date. Only vanilla can convert them, so the official server does it.
//!
//! It works on a copy in a folder next to the world. The world itself is only read, until the copy is finished and was
//! tried out. Then the two are swapped by renaming them, and the old world stays as the backup. So there is always one
//! world that is whole. [`recover`] deals with what is left if the program or the computer dies on the way.
mod files;
mod java;
mod official;

use crate::Config;
use crate::level::{self, Outdated};
use anyhow::{Context, Result, anyhow, bail, ensure};
use gourd_data::{EULA, SERVER_SIZE, VERSION};
use std::fs::{self, File};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The program ends with this code if the world has to be upgraded first. The launcher knows it.
pub const EXIT_CODE: i32 = 26;
/// Where the official server's output goes if it fails, next to the world.
const LOG: &str = "world-upgrade.log";
/// In the work folder: locked while somebody works in it.
const LOCK: &str = "lock";
/// In the work folder: the name of the backup, once the new world is ready to be put in place.
const FINISHED: &str = "finished";

/// What an upgrade will do, for the question whether to do it.
pub struct Plan {
    world: PathBuf,
    from: String,
    parts: usize,
    backup: PathBuf,
    bytes: u64,
    free: Option<u64>,
    java: Option<PathBuf>,
    /// Folders in which other kinds of servers keep the other dimensions.
    apart: Vec<String>,
}

pub enum Progress {
    /// Number and name of the step that begins.
    Step(usize, &'static str),
    Percent(u32),
}
pub const STEPS: [&str; 6] = [
    "Downloading the official server from Mojang",
    "Getting Java, which it needs",
    "Copying the world",
    "Upgrading the copy",
    "Finishing the places where players were",
    "Checking the new world and putting it in place",
];
type Tell<'a> = &'a dyn Fn(Progress);

/// What was done.
pub struct Done {
    pub backup: PathBuf,
    /// Chunks and files that the official server could not convert.
    pub lost: usize,
}

fn stopped(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "The upgrade was cancelled.");
    Ok(())
}

impl Plan {
    pub fn new(outdated: &Outdated) -> Result<Self> {
        let world = files::real(Path::new(&outdated.world))?;
        let name = files::name(&world)?;
        // the name can have anything in it, it comes from the world
        let version: String = outdated.from.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).take(30).collect();
        let base = format!("{name}-backup-{version}");
        let backup = (1..).map(|i| world.with_file_name(if i == 1 { base.clone() } else { format!("{base}-{i}") }));
        let backup = backup.into_iter().find(|p| p.symlink_metadata().is_err()).context("no name is left for the backup")?;
        let apart = ["nether", "the_end"].map(|d| format!("{name}_{d}")).into_iter().filter(|d| world.with_file_name(d).is_dir()).collect();
        let free = files::free_space(world.parent().unwrap_or(&world));
        Ok(Self {
            from: outdated.from.clone(),
            parts: outdated.parts,
            bytes: files::size(&world)?,
            backup,
            free,
            java: java::installed(),
            apart,
            world,
        })
    }

    fn download(&self) -> u64 {
        SERVER_SIZE + if self.java.is_some() { 0 } else { java::SIZE }
    }
    /// What the disk needs to have free, on the safe side.
    fn needed(&self) -> u64 {
        // the official server unpacks itself, and worlds grow: those from before 1.18 get ground below 0
        self.bytes * 3 + SERVER_SIZE * 3 + if self.java.is_some() { 0 } else { java::SIZE }
    }
    fn backup_name(&self) -> String {
        self.backup.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    /// The sentences before the question, which ends with a yes to Mojang's EULA.
    pub fn explain(&self) -> String {
        let world = self.world.display();
        let mut text = match self.parts {
            0 => format!("The world {world} is outdated: it was last saved by Minecraft {}, and Gourd needs {VERSION}.\n", self.from),
            n => format!("The world {world} is partly outdated: {n} chunks or players were last saved by an older version than {VERSION}.\n"),
        };
        text += "Gourd can upgrade it now:\n";
        let what = if self.java.is_some() { "is" } else { "and Java are" };
        text +=
            &format!("  - The official Minecraft server {what} downloaded from Mojang ({}) and deleted afterwards.\n", megabytes(self.download()));
        text += &format!("  - It upgrades a copy of the world ({}). This can take minutes, or longer for large worlds.\n", megabytes(self.bytes));
        text += &format!("  - Your old world is kept in the folder {}.\n", self.backup_name());
        text += "Things from mods and data packs may get lost. Older versions of Minecraft can't open the upgraded world.\n";
        if !self.apart.is_empty() {
            text +=
                &format!("The Nether and the End of this world are in folders of their own ({}). They are not taken over.\n", self.apart.join(", "));
        }
        text + &format!("The official server may only run if you accept Mojang's EULA: {EULA}\nWith Yes you accept it.")
    }

    /// The same for the launcher.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "world": files::name(&self.world).unwrap_or_default(),
            "from": self.from,
            "to": VERSION,
            "parts": self.parts,
            "backup": self.backup_name(),
            "bytes": self.bytes,
            "download": self.download(),
            "java": self.java.is_none(),
            "apart": self.apart,
            "eula": EULA,
            "problem": self.check().err().map(|e| e.to_string()),
        })
    }

    /// Fails if it can't work.
    pub fn check(&self) -> Result<()> {
        ensure!(
            !files::is_mounted(&self.world),
            "{} is a drive or volume of its own, so the upgraded world can't be put in its place. Move the world into an ordinary folder first.",
            self.world.display()
        );
        if let Some(free) = self.free.filter(|f| *f < self.needed()) {
            bail!(
                "There is not enough free space on the disk: the upgrade needs about {}, and {} are free.",
                megabytes(self.needed()),
                megabytes(free)
            );
        }
        java::check(self.java.is_some())
    }

    /// Does it. The user has agreed, also to the EULA. If it fails, the world is as it was.
    pub fn run(&self, config: &Config, cancel: &Arc<AtomicBool>, tell: Tell) -> Result<Done> {
        let jar = |cancel: &Arc<AtomicBool>| {
            files::abandonable(
                cancel,
                |to| {
                    gourd_data::official_server(&|step| {
                        if let gourd_data::Step::Downloading(p) = step {
                            let _ = to.send(p);
                        }
                    })
                },
                &|p| tell(Progress::Percent(p)),
            )
        };
        self.run_with(config, cancel, tell, &jar, java::MANIFEST)
    }

    fn run_with(
        &self,
        config: &Config,
        cancel: &Arc<AtomicBool>,
        tell: Tell,
        jar: &dyn Fn(&Arc<AtomicBool>) -> Result<Vec<u8>>,
        runtimes: &str,
    ) -> Result<Done> {
        self.check()?;
        let step = |n: usize| {
            tell(Progress::Step(n, STEPS[n - 1]));
            stopped(cancel)
        };
        let percent = |p| tell(Progress::Percent(p));
        // nobody may play in it from now on
        let in_use = gourd_world::anvil::lock_session(&self.world.join(files::SESSION))?;
        let work = Work::begin(&self.world)?;

        step(1)?;
        let folder = work.path.join("server");
        let log = self.world.with_file_name(LOG);
        fs::create_dir(&folder)?;
        files::write(&folder.join("server.jar"), &jar(cancel)?)?;
        step(2)?;
        let java = match &self.java {
            Some(java) => java.clone(),
            None => java::download(runtimes, &work.path.join("java"), cancel, &percent)?,
        };
        step(3)?;
        let new = folder.join("world");
        files::copy(&self.world, &new, self.bytes, cancel, &percent).or_else(|e| {
            stopped(cancel)?;
            Err(e).context("The world can't be copied.")
        })?;
        let before = files::chunks(&self.world);
        step(4)?;
        let explain = |e| {
            let full = files::free_space(&folder).is_some_and(|f| f < 20 << 20);
            if full { anyhow!("The disk is full.") } else { e }
        };
        let damaged = official::upgrade(&folder, &java, &log, cancel, &percent).map_err(explain)?;
        step(5)?;
        official::finish(&folder, &java, &log, cancel, &percent).map_err(explain)?;
        step(6)?;
        let mut trial = Config { world_dir: new.to_string_lossy().into_owned(), ..config.clone() };
        // closes it again right away
        drop(level::open(&mut trial).context("The official server is done, but Gourd can't open the result.")?);
        let lost = damaged.max(before.saturating_sub(files::chunks(&new)));
        files::sync(&new)?;
        files::write(&work.path.join(FINISHED), self.backup_name().as_bytes())?;
        stopped(cancel)?;

        // from here on it takes a moment, and must not be interrupted
        drop(in_use);
        ensure!(self.backup.symlink_metadata().is_err(), "{} exists already.", self.backup.display());
        files::rename(&self.world, &self.backup).context("The old world can't be renamed. Is a file in it open in another program?")?;
        if let Err(e) = files::rename(&new, &self.world) {
            files::rename(&self.backup, &self.world).with_context(|| format!("Your world is in {} now.", self.backup.display()))?;
            return Err(e).context("The new world can't be put in place.");
        }
        files::sync_folder(&self.world);
        Ok(Done { backup: self.backup.clone(), lost })
    }
}

fn megabytes(bytes: u64) -> String {
    match bytes.div_ceil(1_000_000) {
        mb @ 0..10_000 => format!("{mb} MB"),
        mb => format!("{} GB", mb / 1000),
    }
}

fn work_folder(world: &Path) -> Result<PathBuf> {
    Ok(world.with_file_name(format!("{}-upgrading", files::name(world)?)))
}

/// The folder next to the world in which everything happens. Removes itself.
struct Work {
    path: PathBuf,
    lock: Option<File>,
}
impl Work {
    fn begin(world: &Path) -> Result<Self> {
        recover(world)?;
        let path = work_folder(world)?;
        ensure!(path.symlink_metadata().is_err(), "There is a folder {} already. Rename or delete it.", path.display());
        let begin = || -> Result<_> {
            fs::create_dir(&path)?;
            let lock = File::create(path.join(LOCK))?;
            lock.try_lock()?;
            Ok(Some(lock))
        };
        let lock = begin().with_context(|| format!("Nothing can be saved in {}.", world.parent().unwrap_or(world).display()))?;
        Ok(Self { path, lock })
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        files::remove(&self.path, self.lock.take());
    }
}

/// Cleans up after an upgrade that was cut off, and finishes it if only the last step was missing. Call it before the world
/// is opened, because the world may be missing at that point.
pub fn recover(world: &Path) -> Result<()> {
    let world = files::real(world)?;
    let work = work_folder(&world)?;
    let Ok(lock) = File::options().write(true).open(work.join(LOCK)) else { return Ok(()) };
    if let Err(fs::TryLockError::WouldBlock) = lock.try_lock() {
        bail!("{} is being upgraded by another program right now.", world.display());
    }
    if let Ok(backup) = fs::read_to_string(work.join(FINISHED))
        && !world.join("level.dat").exists()
    {
        let (new, backup) = (work.join("server/world"), world.with_file_name(backup));
        let there = |p: &Path| p.join("level.dat").is_file();
        if let Some(from) = [&new, &backup].into_iter().find(|p| there(p)) {
            // only works if it is empty
            let _ = fs::remove_dir(&world);
            files::rename(from, &world).with_context(|| format!("Your world is in {} and can't be moved back.", from.display()))?;
        }
    }
    files::remove(&work, Some(lock));
    Ok(())
}

/// True if there is somebody to ask.
pub fn can_ask() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal() && !by_launcher()
}
fn by_launcher() -> bool {
    std::env::var_os(crate::plugins::launcher::VARIABLE).is_some()
}

/// Asks in the terminal and does it. False if the answer was no.
pub fn ask_and_run(config: &Config, outdated: &Outdated) -> Result<bool> {
    let plan = Plan::new(outdated)?;
    println!("\n{}", plan.explain());
    plan.check()?;
    loop {
        print!("Upgrade the world? [Y/N] ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        let end = std::io::stdin().lock().read_line(&mut line)? == 0;
        match line.trim().to_lowercase().as_str() {
            "y" | "yes" => break,
            "n" | "no" => return Ok(false),
            _ if end => return Ok(false),
            _ => println!("Please type Y or N."),
        }
    }
    run_and_print(config, &plan)?;
    Ok(true)
}

/// Prints the steps as `[1/6] name` and `40 %`, which the launcher reads.
fn run_and_print(config: &Config, plan: &Plan) -> Result<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    listen(cancel.clone());
    let pretty = std::io::stdout().is_terminal();
    let (last, open) = (std::cell::Cell::new(0), std::cell::Cell::new(false));
    // whoever listened may be gone, which is no reason to panic
    let say = |text: std::fmt::Arguments| {
        let mut out = std::io::stdout().lock();
        let _ = out.write_fmt(text).and_then(|_| out.flush());
    };
    let tell = |p| match p {
        Progress::Step(n, name) => {
            last.set(0);
            say(format_args!("{}[{n}/{}] {name}\n", if open.take() { "\n" } else { "" }, STEPS.len()));
        }
        Progress::Percent(p) if last.replace(p) == p => {}
        Progress::Percent(p) if pretty => {
            open.set(true);
            say(format_args!("\r      {p} % "));
        }
        Progress::Percent(p) => say(format_args!("{p} %\n")),
    };
    let result = plan.run(config, &cancel, &tell);
    if open.take() {
        say(format_args!("\n"));
    }
    let done = result.map_err(|e| {
        let causes: Vec<String> = e.chain().map(ToString::to_string).collect();
        anyhow!("{} Your world was not changed.", causes.join(" "))
    })?;
    if done.lost > 0 {
        say(format_args!("Careful: {} chunks or files were damaged and could not be upgraded. The old world still has them.\n", done.lost));
    }
    say(format_args!("The world is upgraded to {VERSION}. The old one is in {}\n", done.backup.display()));
    Ok(())
}

/// Cancels when Ctrl+C is pressed, or when the launcher closes the input.
fn listen(cancel: Arc<AtomicBool>) {
    let set = cancel.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        if let Ok(r) = runtime {
            r.block_on(crate::server::shutdown_signal());
            set.store(true, Ordering::Relaxed);
        }
    });
    if by_launcher() {
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            cancel.store(true, Ordering::Relaxed);
        });
    }
}

/// `gourd upgrade-world`
pub fn command(args: &[String]) -> Result<()> {
    let has = |name: &str| args.iter().any(|a| a == name);
    if let Some(other) = args.iter().find(|a| !["--yes", "--plan"].contains(&a.as_str())) {
        bail!("unknown option {other}, there are --yes and --plan");
    }
    let mut config = Config::load("gourd.toml")?;
    ensure!(!config.world_dir.is_empty(), "gourd.toml names no world_dir");
    recover(Path::new(&config.world_dir))?;
    gourd_data::setup(&|step| {
        // the launcher only waits for the plan
        if let Some(text) = crate::plugins::cli::explain(step).filter(|_| !has("--plan")) {
            println!("{text}");
        }
    })?;
    let outdated = match Path::new(&config.world_dir).join("level.dat").exists().then(|| level::open(&mut config)) {
        Some(Err(e)) => e.downcast::<Outdated>()?,
        None => bail!("There is no world in {}.", config.world_dir),
        Some(Ok(_)) if has("--plan") => return Ok(println!("null")),
        Some(Ok(_)) => return Ok(println!("{} is up to date, there is nothing to do.", config.world_dir)),
    };
    if has("--plan") {
        println!("{}", Plan::new(&outdated)?.json());
    } else if has("--yes") {
        let plan = Plan::new(&outdated)?;
        println!("{}\n", plan.explain());
        run_and_print(&config, &plan)?;
    } else if can_ask() {
        if !ask_and_run(&config, &outdated)? {
            println!("The world stays as it is.");
        }
    } else {
        println!("{}\n", Plan::new(&outdated)?.explain());
        bail!("Nobody can answer here. If you agree, run: gourd upgrade-world --yes");
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
