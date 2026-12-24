//! Stands in for the server and the launcher in tests; compiled by the tests with different versions.
fn main() {
    let name = if env!("FAKE_NAME") == "launcher" { "gourd-launcher" } else { "gourd" };
    match std::env::args().nth(1).as_deref() {
        Some("--version") => println!("{name} {} for Minecraft 1", env!("FAKE_VERSION")),
        Some("init") => {
            if env!("FAKE_NAME") == "picky" {
                eprintln!("Error: unknown field `old`");
                std::process::exit(1);
            }
            // works while it is tried out, fails once it is in place
            if env!("FAKE_NAME") == "broken" && !std::env::current_exe().unwrap().parent().unwrap().ends_with("gourd-download") {
                eprintln!("Error: broken");
                std::process::exit(1);
            }
            if !std::path::Path::new("gourd.toml").exists() {
                std::fs::write("gourd.toml", "max_players = 20\n").unwrap();
            }
        }
        // like the real one: keeps a file for every version, and prints its progress
        Some("setup") => {
            let file = concat!("minecraft-data/", env!("FAKE_VERSION"), ".bin");
            std::fs::create_dir_all("minecraft-data").unwrap();
            std::fs::write("minecraft-data/lock", "").unwrap();
            if env!("FAKE_NAME") == "offline" {
                eprintln!("Error: Minecraft's own files are missing and can't be downloaded");
                std::process::exit(1);
            }
            if !std::path::Path::new(file).exists() {
                println!("Downloading\n50 %\n100 %\nPreparing");
                std::fs::write(file, "data").unwrap();
            }
            if env!("FAKE_NAME") == "slow" {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
        // like the real one, for the world "old": files next to it say what goes wrong
        Some("upgrade-world") => upgrade(std::env::args().nth(2).as_deref() == Some("--plan")),
        None if env!("FAKE_NAME") == "old" && std::path::Path::new("old").exists() => {
            eprintln!("Error: old was last saved by Minecraft 1.20.4");
            std::process::exit(26);
        }
        _ => println!("fake server {} running", env!("FAKE_VERSION")),
    }
}

fn upgrade(plan: bool) {
    let there = |name: &str| std::path::Path::new(name).exists();
    let fail = |why: &str| {
        eprintln!("Error: {why} Your world was not changed.");
        std::process::exit(1)
    };
    if plan {
        // the last line counts
        println!("Preparing");
        return match there("old") {
            true => println!(r#"{{"world":"old","from":"1.20.4","to":"26.4.1","bytes":5,"download":6,"java":true,"eula":"https://a.b","new":1}}"#),
            false => println!("null"),
        };
    }
    println!("The world is outdated\n\n[1/6] Downloading\n50 %\n[4/6] Upgrading\n7 %");
    if there("broken") {
        fail("The disk is full.");
    }
    if there("slow") {
        // until the launcher cancels, or dies
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::fs::write("cleaned", "").unwrap();
        fail("The upgrade was cancelled.");
    }
    std::fs::rename("old", "old-backup-1.20.4").unwrap();
    println!("[6/6] Checking\nCareful: 2 chunks\nThe world is upgraded");
}
