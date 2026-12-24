#![windows_subsystem = "windows"]
use anyhow::{Context, Result, bail};
use gourd_launcher::install::Folder;
use gourd_launcher::release::{BASE_VARIABLE, Source};
use gourd_launcher::{plain, terminal, window};
use std::path::PathBuf;

const HELP: &str = "Installs, updates and runs the Gourd server in the folder of this program.

Usage: gourd-launcher [options]
  --terminal         ask in the terminal instead of a window
  --folder <folder>  use another folder
  --releases <url>   look for releases there instead of on GitHub, for tests
  --version          show the version
  --help             show this";

#[derive(Default)]
struct Options {
    terminal: bool,
    folder: Option<PathBuf>,
    releases: Option<String>,
}

fn main() {
    if let Err(e) = start() {
        console(false);
        eprintln!("{}", plain(&e));
        std::process::exit(1);
    }
}

fn start() -> Result<()> {
    let mut options = Options::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str().unwrap_or_default() {
            "--terminal" => options.terminal = true,
            "--folder" => options.folder = Some(args.next().context("--folder needs a folder.")?.into()),
            "--releases" => options.releases = Some(args.next().and_then(|a| a.into_string().ok()).context("--releases needs an address.")?),
            "--version" | "-V" => {
                console(false);
                println!("gourd-launcher {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                console(false);
                println!("{HELP}\n\nThe variable {BASE_VARIABLE} does the same as --releases.");
                return Ok(());
            }
            other => bail!("Unknown option {other}. Try --help."),
        }
    }
    let folder = Folder::new(options.folder)?;
    let source = Source::new(options.releases);
    if !options.terminal {
        let Err(e) = window::run(folder.clone(), source.clone()) else { return Ok(()) };
        console(true);
        println!("No window can be opened here, so the launcher goes on in the terminal. ({e})\n");
    }
    let own = console(true);
    let result = terminal::run(&folder, &source);
    if own {
        // otherwise the last words vanish together with the console window
        if let Err(e) = &result {
            println!("\n{}", plain(e));
        }
        println!("\nPress Enter to close this.");
        let _ = std::io::stdin().read_line(&mut String::new());
        return Ok(());
    }
    result
}

/// Programs without a console window have nowhere to write on Windows. Gets a new console, or else the one this was
/// started from. True if there is a new one.
#[cfg(windows)]
fn console(new: bool) -> bool {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, GetConsoleWindow, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: these calls take no pointers
    unsafe {
        if !GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            return new && !GetConsoleWindow().is_null();
        }
        if new {
            return AllocConsole() != 0;
        }
        AttachConsole(ATTACH_PARENT_PROCESS);
        false
    }
}
#[cfg(not(windows))]
fn console(_: bool) -> bool {
    false
}
