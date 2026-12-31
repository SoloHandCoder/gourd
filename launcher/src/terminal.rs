//! The launcher without a window: the same questions as text.
use crate::install::{Folder, Installed, Next, Step, install_server, update_launcher};
use crate::plain;
use crate::release::{EULA, Release, Source, megabytes, server_asset};
use anyhow::Result;
use std::io::{Write, stdin, stdout};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

pub fn run(folder: &Folder, source: &Source) -> Result<()> {
    println!("Gourd launcher {}\n", env!("CARGO_PKG_VERSION"));
    folder.recover();
    println!("Looking for the newest version ...");
    let mut next = folder.next(&folder.installed(), source);
    loop {
        next = match next {
            Next::Install { release, other_files } => {
                let size = release.asset(&server_asset()).map_or(0, |a| a.size);
                println!("\nThis will install the Gourd server {} ({}) into\n  {}\n", release.version, megabytes(size), folder.path.display());
                println!("It adds the server, a plugins folder and the settings file gourd.toml.");
                println!("Minecraft's own files (64 MB) are downloaded from Mojang. Mojang's EULA applies to them: {EULA}");
                if !other_files.is_empty() {
                    println!("Careful: this folder has other files in it ({}). A folder of its own is tidier.", list(&other_files));
                }
                if !ask("Install it?") {
                    println!("Nothing was installed.");
                    return Ok(());
                }
                if !attempt(|| server(folder, source, &release)) {
                    if !ask("Try again?") {
                        return Ok(());
                    }
                    Next::Install { release, other_files }
                } else {
                    Next::Run { version: release.version, note: None }
                }
            }
            Next::Update { release, from, server: with_server, launcher } => {
                match &from {
                    Some(v) if with_server => println!("\nVersion {} is available. You have {v}.", release.version),
                    Some(_) => println!("\nA new launcher is available: version {}. You have {}.", release.version, env!("CARGO_PKG_VERSION")),
                    None => println!("\nThe server in this folder doesn't work. Version {} can replace it.", release.version),
                }
                match release.short_notes() {
                    Some(notes) => println!("\n{notes}\n"),
                    None if !release.page.is_empty() => println!("What is new: {}", release.page),
                    None => {}
                }
                println!("Your worlds, settings and plugins stay as they are.");
                let mut done = false;
                if ask("Update?") {
                    done = !with_server || attempt(|| server(folder, source, &release));
                    if done && launcher {
                        match update_launcher(folder, source, &release, &AtomicBool::new(false), &|_, _| {}) {
                            // a new program can't take over the console on Windows
                            #[cfg(unix)]
                            Ok(()) => {
                                if ask("The launcher is updated too. Restart it to use the new one?") {
                                    use std::os::unix::process::CommandExt;
                                    return Err(std::process::Command::new(&folder.launcher).args(std::env::args_os().skip(1)).exec().into());
                                }
                            }
                            #[cfg(not(unix))]
                            Ok(()) => println!("The launcher is updated too, from its next start on."),
                            Err(e) => println!("The launcher itself couldn't be updated: {}\nDownload it again from {}", plain(&e), release.page),
                        }
                    }
                }
                match from {
                    _ if done && with_server => Next::Run { version: release.version, note: None },
                    Some(version) => Next::Run { version, note: None },
                    None => return Ok(()),
                }
            }
            Next::Run { version, note } => {
                note.iter().for_each(|n| println!("\n{n}"));
                println!("\nGourd {version} is installed.");
                if ask("Run the server?") {
                    println!("Type \"stop\" to save the world and stop the server.\n");
                    return start(folder);
                }
                return Ok(());
            }
            Next::Stuck(why) => {
                println!("\n{why}");
                if folder.installed() == Installed::No {
                    println!("Nothing was installed.");
                }
                return Ok(());
            }
        }
    }
}

fn list(names: &[String]) -> String {
    let more = names.len().saturating_sub(3);
    let first = names[..names.len() - more].join(", ");
    if more > 0 { format!("{first} and {more} more") } else { first }
}

/// Asks until the answer is clear. The end of the input means no.
fn ask(question: &str) -> bool {
    loop {
        print!("{question} [Y/N] ");
        let _ = stdout().flush();
        let mut line = String::new();
        if stdin().read_line(&mut line).unwrap_or(0) == 0 {
            println!();
            return false;
        }
        match line.trim().to_lowercase().as_str() {
            "y" | "yes" => return true,
            "n" | "no" => return false,
            _ => println!("Please type Y or N."),
        }
    }
}

fn attempt(what: impl FnOnce() -> Result<()>) -> bool {
    what().inspect_err(|e| println!("\n{}\n", plain(e))).is_ok()
}

fn server(folder: &Folder, source: &Source, release: &Release) -> Result<()> {
    let last = Mutex::new((None, 0));
    let report = |step, part: f32| {
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        let percent = (part * 10.0) as u32 * 10;
        if *last == (Some(step), percent) {
            return;
        }
        let first = last.0 != Some(step);
        *last = (Some(step), percent);
        match step {
            Step::Download => print!("\r  Downloading ... {percent} %"),
            Step::Verify if percent == 0 => print!("\n  Checking the download ..."),
            Step::Verify => println!(" fine"),
            Step::Files if part < 1.0 => print!("\r  Downloading Minecraft's own files from Mojang ... {percent} %"),
            Step::Files if first => println!("  Minecraft's own files are there already"),
            Step::Files => println!("\r  Downloading Minecraft's own files from Mojang ... done"),
            Step::Place => println!("  Server put in place"),
            Step::Settings => println!("  Plugins folder and settings are ready"),
            Step::Launcher => {}
        }
        let _ = stdout().flush();
    };
    install_server(folder, source, release, &AtomicBool::new(false), &report)
}

/// Hands the terminal over to the server.
fn start(folder: &Folder) -> Result<()> {
    let mut command = std::process::Command::new(folder.server());
    command.current_dir(&folder.path);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().into())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        // Ctrl+C reaches both programs; the launcher waits while the server saves
        unsafe extern "system" fn ignore(_: u32) -> i32 {
            1
        }
        // SAFETY: the handler does nothing
        unsafe { SetConsoleCtrlHandler(Some(ignore), 1) };
        let status = command.status()?;
        anyhow::ensure!(status.success(), "The server ended with an error, see above.");
        Ok(())
    }
}
