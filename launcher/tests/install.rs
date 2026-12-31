//! Installing and updating from a release server on this computer.
mod common;
use common::{Releases, fake, folder, listing};
use gourd_launcher::install::{Folder, Installed, Next, Step, install_server, update_launcher};
use gourd_launcher::release::{Release, Source, launcher_asset, server_asset};
use semver::Version;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

fn install(folder: &Folder, source: &Source, release: &Release) -> Result<(), String> {
    install_server(folder, source, release, &AtomicBool::new(false), &|_, _| {}).map_err(|e| gourd_launcher::plain(&e))
}
fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

/// Runs the launcher in the terminal and types the answers.
fn terminal(folder: &Folder, releases: &str, answers: &str) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_gourd-launcher"));
    c.args(["--terminal", "--releases", releases, "--folder"]).arg(&folder.path);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(answers.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn fresh_install() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let Next::Install { release, other_files } = folder.next(&folder.installed(), &releases.source()) else { panic!() };
    assert!(other_files.is_empty());
    install(&folder, &releases.source(), &release).unwrap();
    assert_eq!(folder.installed(), Installed::Yes(v("0.1.0")));
    let data = folder.path.join("minecraft-data");
    let mut expected = vec![folder.server(), folder.launcher.clone(), folder.path.join("gourd.toml"), folder.path.join("plugins")];
    expected.extend([data.join("0.1.0.bin"), data.join("lock"), data]);
    expected.sort();
    assert_eq!(listing(&folder.path).into_iter().map(|(p, _)| p).collect::<Vec<_>>(), expected);
    // the same version again: nothing to do but to run it
    assert!(matches!(folder.next(&folder.installed(), &releases.source()), Next::Run { note: None, .. }));
}

#[test]
fn no_leaves_nothing_behind() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let before = listing(&folder.path);
    let said = terminal(&folder, &releases.url, "what\nn\n");
    assert!(said.contains("install the Gourd server 0.1.0") && said.contains(&folder.path.display().to_string()), "{said}");
    assert!(said.contains("Please type Y or N") && said.contains("Nothing was installed"), "{said}");
    assert_eq!(listing(&folder.path), before);
}

#[test]
fn installs_and_runs_in_the_terminal() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let said = terminal(&folder, &releases.url, "y\nY\n");
    assert!(said.contains("Gourd 0.1.0 is installed") && said.contains("fake server 0.1.0 running"), "{said}");
    assert!(said.contains("downloaded from Mojang. Mojang's EULA applies to them: https://aka.ms/MinecraftEULA"), "{said}");
    assert!(said.contains("own files from Mojang ... 50 %") && said.contains("own files from Mojang ... done"), "{said}");
}

#[cfg(target_os = "linux")]
#[test]
fn goes_on_in_the_terminal_without_a_display() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let mut c = Command::new(env!("CARGO_BIN_EXE_gourd-launcher"));
    c.args(["--releases", &releases.url, "--folder"]).arg(&folder.path).stdin(Stdio::null());
    let out = c.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET").output().unwrap();
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success() && said.contains("No window can be opened") && said.contains("Nothing was installed"), "{said}");
}

#[test]
fn damaged_and_interrupted_downloads() {
    for (cut, expected) in [(false, "doesn't match its checksum"), (true, "broke off")] {
        let releases = Releases::new();
        releases.publish_fake("0.1.0");
        let release = releases.source().latest().unwrap();
        let path = format!("/0.1.0/{}", server_asset());
        if cut {
            releases.cut(&path)
        } else {
            releases.corrupt(&path)
        }
        let (_dir, folder) = folder();
        let before = listing(&folder.path);
        let e = install(&folder, &releases.source(), &release).unwrap_err();
        assert!(e.contains(expected), "{e}");
        assert_eq!(listing(&folder.path), before);
    }
}

#[test]
fn an_update_keeps_everything_of_the_user() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let source = releases.source();
    install(&folder, &source, &source.latest().unwrap()).unwrap();
    let own = [("gourd.toml", "# mine\nmax_players = 3\nold = 1\n"), ("plugins/a.wasm", "plugin"), ("world/level.dat", "world"), ("ops.json", "[]")];
    fs::create_dir(folder.path.join("world")).unwrap();
    for (name, text) in own {
        fs::write(folder.path.join(name), text).unwrap();
    }

    // newer than this launcher will ever be
    releases.publish_fake("99.0.0");
    // refused
    let said = terminal(&folder, &releases.url, "n\nn\n");
    assert!(said.contains("Version 99.0.0 is available. You have 0.1.0") && said.contains("- Fewer bugs"), "{said}");
    assert!(said.contains("Gourd 0.1.0 is installed"), "{said}");
    assert_eq!(folder.installed(), Installed::Yes(v("0.1.0")));

    // accepted, together with the launcher
    let Next::Update { release, from, server: true, launcher: true } = folder.next(&folder.installed(), &source) else { panic!() };
    assert_eq!(from, Some(v("0.1.0")));
    install(&folder, &source, &release).unwrap();
    update_launcher(&folder, &source, &release, &AtomicBool::new(false), &|_, _| {}).unwrap();
    assert_eq!(folder.installed(), Installed::Yes(v("99.0.0")));
    let launcher = Command::new(&folder.launcher).arg("--version").output().unwrap();
    assert!(launcher.stdout.starts_with(b"gourd-launcher 99.0.0"));
    // the launcher that still runs is the old one, but doesn't offer the same update again
    assert!(matches!(folder.next(&folder.installed(), &source), Next::Run { note: None, .. }));
    for (name, text) in own {
        assert_eq!(fs::read_to_string(folder.path.join(name)).unwrap(), text);
    }
    // the data of the old server is left to the new one, which deletes it when it runs
    assert_eq!(listing(&folder.path).len(), 12, "{:?}", listing(&folder.path));
}

#[test]
fn a_failed_update_puts_everything_back() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let source = releases.source();
    install(&folder, &source, &source.latest().unwrap()).unwrap();
    let before = listing(&folder.path);
    // `picky` fails before it is put in place, `offline` neither gets Mojang's files, `broken` fails after that, the last has another version than announced
    for (server, says) in [
        (fake("picky", "0.2.0"), "can't read your settings"),
        (fake("offline", "0.2.0"), "can't be downloaded"),
        (fake("broken", "0.2.0"), "broken"),
        (fake("server", "0.1.5"), "different version"),
    ] {
        releases.publish("0.2.0", &server, b"a launcher");
        let e = install(&folder, &source, &source.latest().unwrap()).unwrap_err();
        assert!(e.contains(says), "{e}");
        assert_eq!(folder.installed(), Installed::Yes(v("0.1.0")));
        assert_eq!(listing(&folder.path), before);
    }
    // a launcher that doesn't work isn't used either
    releases.corrupt(&format!("/0.2.0/{}", launcher_asset()));
    update_launcher(&folder, &source, &source.latest().unwrap(), &AtomicBool::new(false), &|_, _| {}).unwrap_err();
    assert_eq!(listing(&folder.path), before);
}

/// Power loss or a virus scanner can leave the old server aside at any point.
#[test]
fn an_update_that_was_cut_off_is_repaired() {
    let (_dir, folder) = folder();
    let old = folder.server().with_file_name(if cfg!(windows) { "gourd-old.exe" } else { "gourd-old" });
    let place = |path: &std::path::Path, name: &str, version: &str| {
        fs::write(path, fake(name, version)).unwrap();
        #[cfg(unix)]
        fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    };
    // the new server, the folder for downloads, and what has to be there afterwards
    for (new, work, expected) in [
        (None, true, "0.1.0"),
        (None, false, "0.1.0"),
        (Some("broken"), true, "0.1.0"),
        (Some("broken"), false, "0.1.0"),
        (Some("server"), true, "0.2.0"),
        (Some("server"), false, "0.2.0"),
    ] {
        place(&old, "server", "0.1.0");
        let _ = fs::remove_file(folder.server());
        if let Some(name) = new {
            place(&folder.server(), name, "0.2.0");
        }
        if work {
            fs::create_dir(folder.path.join("gourd-download")).unwrap();
        }
        folder.recover();
        assert_eq!(folder.installed(), Installed::Yes(v(expected)), "{new:?} {work}");
        assert!(!old.exists() && !folder.path.join("gourd-download").exists(), "{new:?} {work}");
    }
}

#[test]
fn a_server_that_starts_during_the_download_is_left_alone() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let source = releases.source();
    install(&folder, &source, &source.latest().unwrap()).unwrap();
    releases.publish_fake("0.2.0");
    fs::create_dir(folder.path.join("world")).unwrap();
    let lock = fs::File::create(folder.path.join("world/session.lock")).unwrap();
    let start = |_, _| drop(lock.try_lock());
    let e = install_server(&folder, &source, &source.latest().unwrap(), &AtomicBool::new(false), &start).unwrap_err();
    assert!(e.to_string().contains("started in the meantime"), "{e}");
    assert_eq!(folder.installed(), Installed::Yes(v("0.1.0")));
}

#[test]
fn a_failed_first_install_leaves_nothing() {
    let releases = Releases::new();
    for (name, says) in [("broken", "broken"), ("offline", "can't be downloaded")] {
        releases.publish("0.1.0", &fake(name, "0.1.0"), b"");
        let (_dir, folder) = folder();
        let before = listing(&folder.path);
        let e = install(&folder, &releases.source(), &releases.source().latest().unwrap()).unwrap_err();
        assert!(e.contains(says), "{e}");
        assert_eq!(listing(&folder.path), before);
    }
}

#[test]
fn the_download_from_mojang_can_be_cancelled() {
    let releases = Releases::new();
    releases.publish("0.1.0", &fake("slow", "0.1.0"), b"");
    let (_dir, folder) = folder();
    let before = listing(&folder.path);
    let cancel = AtomicBool::new(false);
    let report = |step, part| cancel.store(step == Step::Files && part > 0.4, Ordering::Relaxed);
    let e = install_server(&folder, &releases.source(), &releases.source().latest().unwrap(), &cancel, &report).unwrap_err();
    assert!(e.to_string().contains("cancelled"), "{e}");
    assert_eq!(listing(&folder.path), before);
}

#[test]
fn offline_and_without_releases() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    // nothing listens on port 9 here
    let offline = Source::new(Some("http://127.0.0.1:9".into()));
    assert!(matches!(folder.next(&Installed::No, &offline), Next::Stuck(why) if why.contains("can't be reached")));
    install(&folder, &releases.source(), &releases.source().latest().unwrap()).unwrap();
    let installed = folder.installed();
    assert!(matches!(folder.next(&installed, &offline), Next::Run { note: Some(n), .. } if n.contains("can't be reached")));
    for (status, says) in [(404, "no published version"), (403, "too many requests"), (500, "error 500")] {
        releases.put("/releases/latest", status, vec![]);
        assert!(matches!(folder.next(&installed, &releases.source()), Next::Run { note: Some(n), .. } if n.contains(says)));
    }
    releases.put("/releases/latest", 200, b"<html>".to_vec());
    assert!(matches!(folder.next(&installed, &releases.source()), Next::Run { note: Some(n), .. } if n.contains("unexpected")));
}

#[test]
fn a_server_that_does_not_run_is_replaced() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    fs::write(folder.server(), "half a file").unwrap();
    assert_eq!(folder.installed(), Installed::Broken);
    let Next::Update { release, from: None, server: true, .. } = folder.next(&Installed::Broken, &releases.source()) else { panic!() };
    install(&folder, &releases.source(), &release).unwrap();
    assert_eq!(folder.installed(), Installed::Yes(v("0.1.0")));
    // once more, now with Minecraft's files in place
    fs::write(folder.server(), "half a file").unwrap();
    let said = terminal(&folder, &releases.url, "y\nn\n");
    assert!(said.contains("files are there already") && !said.contains("from Mojang"), "{said}");
}

#[test]
fn no_update_while_the_server_runs() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    let source = releases.source();
    install(&folder, &source, &source.latest().unwrap()).unwrap();
    fs::create_dir(folder.path.join("world")).unwrap();
    let lock = fs::File::create(folder.path.join("world/session.lock")).unwrap();
    lock.lock().unwrap();
    releases.publish_fake("0.2.0");
    assert!(matches!(folder.next(&folder.installed(), &source), Next::Run { note: Some(n), .. } if n.contains("Stop the server")));
    assert!(install(&folder, &source, &source.latest().unwrap()).is_err());
    drop(lock);
    assert!(matches!(folder.next(&folder.installed(), &source), Next::Update { .. }));
}

#[test]
fn unsuitable_folders() {
    let releases = Releases::new();
    releases.publish_fake("0.1.0");
    let (_dir, folder) = folder();
    for name in ["holiday.jpg", "gourd-launcher-linux-x64.tar.gz", "notes.txt"] {
        fs::write(folder.path.join(name), "").unwrap();
    }
    let Next::Install { other_files, .. } = folder.next(&Installed::No, &releases.source()) else { panic!() };
    assert_eq!(other_files, ["holiday.jpg", "notes.txt"]);

    // root may write everywhere, so this uses a folder that is gone
    let gone = Folder { path: folder.path.join("gone"), ..folder.clone() };
    assert!(matches!(gone.next(&Installed::No, &releases.source()), Next::Stuck(why) if why.contains("Nothing can be saved in")));
    fs::create_dir(folder.server()).unwrap();
    assert!(matches!(folder.next(&folder.installed(), &releases.source()), Next::Stuck(why) if why.contains("folder called")));
}
