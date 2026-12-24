//! `/news` shows a text from a web server. The game doesn't wait for the answer.
//!
//! The owner has to allow the connection; the server log says how.
use gourd_plugin::*;

config! {
    struct Config {
        url: String = "https://example.com/news.txt",
    }
}

#[plugin(name = "News")]
fn main(server: &mut Setup) {
    let config = Config::load();
    server.command("news", |ctx| {
        let player = ctx.player()?;
        player.message("&7Looking...");
        fetch(&config.url).send(move |answer| match answer {
            Ok(a) if a.is_ok() => player.message(a.text()),
            Ok(a) => player.message(format!("&cThe web server says {}", a.status)),
            Err(e) => player.message(format!("&cNo news: {}", e.message())),
        })
    });
}
