use gourd_server::{Config, Server};

fn main() -> anyhow::Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init();
    let config = Config::load("gourd.toml")?;
    Server::start(config)?.run();
    Ok(())
}
