//! Every `.txt` file in `plugins/Texts/` becomes a command: `rules.txt` is shown by `/rules`. The first line can be
//! `on join`, then players also see it when they join. `/texts reload` reads the files again.
use gourd_plugin::*;

/// What came from the files, to take it away again.
#[derive(Default)]
struct Loaded {
    commands: Vec<CommandHandle>,
    listeners: Vec<Listener>,
}

#[plugin(name = "Texts")]
fn main(server: &mut Setup) -> Result {
    let loaded = shared(Loaded::default());
    if list_files("").is_empty() {
        write_file("rules.txt", "on join\n&6Our rules:\n&71. Be nice\n&72. No cheating\n")?;
    }
    loaded.set(read_all());

    let reload = move |ctx: &mut Ctx| {
        let old = loaded.edit(std::mem::take);
        old.commands.iter().for_each(CommandHandle::remove);
        old.listeners.into_iter().for_each(Listener::remove);
        let new = read_all();
        ctx.reply(format!("&aThere are {} texts now", new.commands.len()));
        loaded.set(new);
    };
    server.command("texts reload", reload).description("Read the text files again").op();
    Ok(())
}

fn read_all() -> Loaded {
    let mut all = Loaded::default();
    for file in list_files("").iter().filter(|f| f.path.ends_with(".txt")) {
        if let Err(e) = read(&file.path, &mut all) {
            warn!("{}: {}", file.path, e.message());
        }
    }
    all
}
fn read(path: &str, all: &mut Loaded) -> Result {
    let text = read_file(path)?;
    let (on_join, text) = match text.strip_prefix("on join\n") {
        Some(rest) => (true, rest.to_owned()),
        None => (false, text),
    };
    // folder/rules.txt becomes /rules
    let name = path.trim_end_matches(".txt").rsplit('/').next().unwrap_or(path);
    let content = text.clone();
    let command = new_command(name, move |ctx| ctx.reply(content.trim_end())).description(format!("Shows {path}")).add()?;
    all.commands.push(command);
    if on_join {
        all.listeners.push(listen(move |e: &mut JoinEvent| e.player.message(text.trim_end())));
    }
    Ok(())
}
