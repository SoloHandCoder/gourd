use gourd_server::{Config, Server, level, upgrade};
use std::path::Path;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> anyhow::Result<()> {
    let began = std::time::Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(result) = gourd_server::plugins::cli::run(&args) {
        return result;
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    // with nobody left to read the output, complaining about it would panic, and the world would not be saved
    tracing_subscriber::fmt().with_env_filter(filter).with_target(false).log_internal_errors(false).init();
    let config = Config::load("gourd.toml")?;
    gourd_data::setup(&|step| {
        if let Some(text) = gourd_server::plugins::cli::explain(step) {
            tracing::info!("{text}");
        }
    })?;
    gourd_data::tidy();
    // the game thread takes part in what it hands out, so a tick doesn't have to wait for other threads to wake up
    let pool = rayon::ThreadPoolBuilder::new().use_current_thread().thread_name(|i| format!("tick {i}"));
    pool.build_global()?;
    if config.persistent() {
        upgrade::recover(Path::new(&config.world_dir))?;
    }
    let server = match Server::start(config.clone()) {
        Err(e) => match e.downcast_ref::<level::Outdated>() {
            None => return Err(e),
            Some(old) if upgrade::can_ask() => {
                if !upgrade::ask_and_run(&config, old)? {
                    println!("The world stays as it is. The server can't run without the upgrade.");
                    return Ok(());
                }
                Server::start(config)?
            }
            Some(old) => {
                eprintln!("Error: {old}");
                std::process::exit(upgrade::EXIT_CODE);
            }
        },
        server => server?,
    };
    // the launcher looks for this line
    tracing::info!("Done! Online in {} ms", began.elapsed().as_millis());
    server.run();
    Ok(())
}
