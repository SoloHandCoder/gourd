//! Starting programs.
use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// A command that opens no console window on Windows.
pub fn hidden(program: &Path, folder: &Path) -> Command {
    let mut c = Command::new(program);
    c.current_dir(folder);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// Starts a program that may have been written a moment ago.
pub fn spawn(c: &mut Command) -> std::io::Result<Child> {
    let began = Instant::now();
    loop {
        match c.spawn() {
            // another thread that starts a program may hold the new file open for a moment
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy && began.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

/// Runs a program that takes its time, and hands on what it prints line by line. If `cancel` is set its input ends, and it
/// has `patience` to end by itself. Then the result is what it makes of it, because it may have been done already.
pub fn follow(mut command: Command, cancel: &AtomicBool, patience: Duration, line: &dyn Fn(&str)) -> Result<()> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn(&mut command).with_context(|| format!("{} doesn't start", command.get_program().to_string_lossy()))?;
    let mut input = child.stdin.take();
    let (to, from) = channel();
    let out = BufReader::new(child.stdout.take().context("no output")?);
    std::thread::spawn(move || out.lines().map_while(Result::ok).try_for_each(|l| to.send(l)));
    let mut err = child.stderr.take().context("no output")?;
    let err = std::thread::spawn(move || {
        let mut all = vec![];
        let _ = err.read_to_end(&mut all);
        String::from_utf8_lossy(&all).into_owned()
    });
    let mut cancelled = None;
    loop {
        match from.recv_timeout(Duration::from_millis(100)) {
            Ok(l) => line(&l),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if cancel.load(Ordering::Relaxed) {
            input = None;
            if cancelled.get_or_insert_with(Instant::now).elapsed() >= patience {
                let _ = child.kill();
                let _ = child.wait();
                bail!("This was cancelled.");
            }
        }
    }
    drop(input);
    let status = child.wait()?;
    let err = err.join().unwrap_or_default();
    if !status.success() {
        bail!(reason(&err));
    }
    Ok(())
}

/// What a program that failed said last, or that it said nothing.
fn reason(err: &str) -> String {
    match err.trim().trim_start_matches("Error: ") {
        "" => "It was ended before it was done.".into(),
        why => why.into(),
    }
}

/// Runs a program that only prints a few lines, and returns them.
pub fn output(program: &Path, folder: &Path, args: &[&str]) -> Result<String> {
    let mut command = hidden(program, folder);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn(&mut command).with_context(|| format!("{} doesn't start", program.display()))?;
    let began = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        // virus scanners can take their time with a new program
        if began.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} doesn't answer", program.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (mut out, mut err) = (String::new(), String::new());
    child.stdout.take().context("no output")?.read_to_string(&mut out)?;
    child.stderr.take().context("no output")?.read_to_string(&mut err)?;
    if !status.success() {
        bail!(reason(&err));
    }
    Ok(out)
}
