//! Everything the program does besides running the server: `gourd setup`, `gourd new-plugin <name>`...
use anyhow::{Context, Result, bail, ensure};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET: &str = "wasm32-unknown-unknown";
const REPOSITORY: &str = "https://github.com/SoloHandCoder/gourd";

const HELP: &str = "Usage:
  gourd                                    start the server
  gourd init                               write gourd.toml if it is missing, and check it
  gourd setup                              download Minecraft's own files from Mojang, if they are missing
  gourd upgrade-world                      upgrade a world of an older Minecraft version, after asking
      --yes                                don't ask; this also accepts Mojang's EULA
  gourd --version                          show the version
  gourd new-plugin <name>                  make a new plugin project
      --gourd <folder>                     use the plugin API from a local copy of Gourd
  gourd build-plugin [folder]              build a plugin and copy it to the plugins folder
      --to <folder>                        copy it somewhere else";

/// Runs a subcommand, or returns `None` if the server should start.
pub fn run(args: &[String]) -> Option<Result<()>> {
    let (command, rest) = args.split_first()?;
    let option = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).map(PathBuf::from);
    // the values of options are not what we look for
    let first = rest.iter().enumerate().find(|(i, a)| !a.starts_with("--") && (*i == 0 || !rest[i - 1].starts_with("--"))).map(|a| a.1);
    Some(match command.as_str() {
        "new-plugin" => match first {
            Some(name) => new_plugin(name, option("--gourd").as_deref()),
            None => Err(anyhow::anyhow!("How should it be called? For example: gourd new-plugin my-first-plugin")),
        },
        "build-plugin" => {
            let dir = Path::new(first.map_or(".", |f| f));
            let to = option("--to").unwrap_or_else(|| plugin_folder(Path::new("."), dir));
            build_plugin(dir, &to).map(|_| ())
        }
        "init" => crate::Config::load("gourd.toml").map(|_| println!("gourd.toml is ready")),
        "setup" => {
            // whoever listened may be gone, that is no reason to stop
            let say = |text: String| drop(writeln!(std::io::stdout(), "{text}"));
            gourd_data::setup(&|step| explain(step).into_iter().for_each(say)).map(|_| say("Minecraft's own files are ready".into()))
        }
        "upgrade-world" => crate::upgrade::command(rest),
        "--version" | "-V" => {
            println!("gourd {} for Minecraft {}", env!("CARGO_PKG_VERSION"), gourd_data::VERSION);
            Ok(())
        }
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            Ok(())
        }
        other => Err(anyhow::anyhow!("unknown command {other}\n{HELP}")),
    })
}

/// Tells in plain words how Minecraft's own files are getting on. The launcher reads the lines that end with %.
pub fn explain(step: gourd_data::Step) -> Option<String> {
    use gourd_data::Step::*;
    Some(match step {
        Waiting => "Another program is preparing Minecraft's own files, waiting for it".into(),
        WrongFile => format!("The server.jar for Minecraft's own files isn't the official one of {}, so it isn't used", gourd_data::VERSION),
        Downloading(0) => format!("Downloading Minecraft's own files from Mojang, which happens once. Mojang's EULA applies: {}", gourd_data::EULA),
        Downloading(p) if p % 10 == 0 => format!("{p} %"),
        Downloading(_) => return None,
        Preparing => "Preparing Minecraft's own files".into(),
    })
}

/// Makes a project folder named after the plugin.
pub fn new_plugin(name: &str, gourd: Option<&Path>) -> Result<()> {
    let path = Path::new(name);
    let title = path.file_name().context("this is not a usable name")?.to_string_lossy().trim().to_owned();
    let krate = title.to_lowercase().replace([' ', '_'], "-");
    ensure!(
        krate.starts_with(|c: char| c.is_ascii_lowercase()) && krate.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && krate.len() <= 40,
        "a plugin name starts with a letter and has only letters, digits, spaces and -"
    );
    let dir = path.with_file_name(&krate);
    ensure!(!dir.exists(), "{} already exists", dir.display());
    let api = match gourd {
        Some(g) => {
            let api = g.join("crates/gourd-plugin");
            let api = api.canonicalize().with_context(|| format!("there is no {}", api.display()))?;
            format!("{{ path = {:?} }}", api.to_string_lossy())
        }
        None => format!("{{ git = \"{REPOSITORY}\" }}"),
    };
    let fill = |t: &str| t.replace("{{crate}}", &krate).replace("{{title}}", &title).replace("{{api}}", &api).replace("{{target}}", TARGET);
    let files = [
        ("Cargo.toml", include_str!("template/Cargo.toml.txt")),
        ("src/lib.rs", include_str!("template/lib.rs.txt")),
        ("README.md", include_str!("template/README.md.txt")),
        (".cargo/config.toml", include_str!("template/config.toml.txt")),
        (".gitignore", "/target/\n"),
    ];
    for (file, text) in files {
        let p = dir.join(file);
        std::fs::create_dir_all(p.parent().unwrap_or(&dir))?;
        std::fs::write(&p, fill(text)).with_context(|| format!("could not write {}", p.display()))?;
    }
    println!("Made {0}. Look at {0}/src/lib.rs, then run: gourd build-plugin {0}", dir.display());
    Ok(())
}

/// Where the server looks for plugins, if this runs in its folder `here` or in a project inside of that.
fn plugin_folder(here: &Path, project: &Path) -> PathBuf {
    let set = |dir: &Path| -> Option<PathBuf> {
        let config: toml::Table = std::fs::read_to_string(dir.join("gourd.toml")).ok()?.parse().ok()?;
        Some(dir.join(config.get("plugin_dir").and_then(|d| d.as_str()).filter(|d| !d.is_empty()).unwrap_or("plugins")))
    };
    let above = here.join("..");
    let inside = here.join(project).canonicalize().ok().is_some_and(|p| here.canonicalize().is_ok_and(|h| h == p));
    set(here).or_else(|| set(&above).filter(|_| inside)).unwrap_or_else(|| here.join("plugins"))
}

/// Builds the plugin in `dir` and copies the result to `to`. Returns the new file.
pub fn build_plugin(dir: &Path, to: &Path) -> Result<PathBuf> {
    ensure!(dir.join("Cargo.toml").exists(), "there is no plugin project in {} (no Cargo.toml)", dir.display());
    ensure_target()?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args(["build", "--release", "--target", TARGET, "--message-format=json-render-diagnostics"])
        .current_dir(dir)
        .stderr(std::process::Stdio::inherit())
        .output()
        .context("could not run cargo; is Rust installed? See https://rustup.rs")?;
    ensure!(out.status.success(), "the plugin has errors, see above");
    // the last .wasm is the plugin itself, dependencies come first
    let made = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .flat_map(|v| v["filenames"].as_array().cloned().unwrap_or_default())
        .filter_map(|f| f.as_str().filter(|f| f.ends_with(".wasm")).map(PathBuf::from))
        .next_back();
    let Some(made) = made else { bail!("no .wasm file was made; Cargo.toml needs crate-type = [\"cdylib\"] under [lib]") };
    std::fs::create_dir_all(to)?;
    let target = to.join(made.file_name().context("bad file name")?);
    // copy next to it first, so a running server never sees half a file
    let tmp = target.with_extension("part");
    std::fs::copy(&made, &tmp)?;
    std::fs::rename(&tmp, &target)?;
    let kb = std::fs::metadata(&target)?.len() / 1024;
    println!("Built {} ({kb} KB). In a running server use: /plugin reload", target.display());
    Ok(target)
}

/// Installs the wasm target if rustup is there and it's missing.
fn ensure_target() -> Result<()> {
    let Ok(out) = Command::new("rustup").args(["target", "list", "--installed"]).output() else { return Ok(()) };
    if !out.status.success() || String::from_utf8_lossy(&out.stdout).lines().any(|l| l.trim() == TARGET) {
        return Ok(());
    }
    println!("Installing the Rust target {TARGET}");
    let ok = Command::new("rustup").args(["target", "add", TARGET]).status()?.success();
    ensure!(ok, "could not install it; try: rustup target add {TARGET}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_go_where_the_server_looks() {
        let base = std::env::temp_dir().join(format!("gourd-where-{}", std::process::id()));
        let project = base.join("my-plugin");
        std::fs::create_dir_all(&project).unwrap();
        assert_eq!(plugin_folder(&base, Path::new("my-plugin")), base.join("plugins"));
        std::fs::write(base.join("gourd.toml"), "plugin_dir = \"mods\"\n").unwrap();
        assert_eq!(plugin_folder(&base, Path::new("my-plugin")), base.join("mods"));
        // in the folder of the project itself
        assert_eq!(plugin_folder(&project, Path::new(".")), project.join("../mods"));
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn options_can_come_first() {
        let base = std::env::temp_dir().join(format!("gourd-options-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let gourd = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").to_string_lossy().into_owned();
        run(&["new-plugin".into(), "--gourd".into(), gourd, base.join("first").to_string_lossy().into_owned()]).unwrap().unwrap();
        assert!(std::fs::read_to_string(base.join("first/Cargo.toml")).unwrap().contains("path = "));
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn project_from_template() {
        let base = std::env::temp_dir().join(format!("gourd-new-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        new_plugin(&base.join("My Plugin").to_string_lossy(), None).unwrap();
        let dir = base.join("my-plugin");
        let toml: toml::Table = toml::from_str(&std::fs::read_to_string(dir.join("Cargo.toml")).unwrap()).unwrap();
        assert_eq!(toml["package"]["name"].as_str(), Some("my-plugin"));
        assert!(std::fs::read_to_string(dir.join("src/lib.rs")).unwrap().contains("name = \"My Plugin\""));
        assert!(new_plugin(&dir.to_string_lossy(), None).unwrap_err().to_string().contains("already exists"));
        assert!(new_plugin("../4bad!", None).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
}
