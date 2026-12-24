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
        _ => println!("fake server {} running", env!("FAKE_VERSION")),
    }
}
