//! Spleef: break the snow under the others, last one standing wins. Everyone joins with `/spleef`.
use gourd_plugin::*;

const SIZE: i32 = 12;
const FLOOR: BlockPos = BlockPos::new(1000, 200, 1000);

config! {
    struct Config {
        /// Players needed to start.
        min_players: usize = 2,
        /// Seconds from the first player to the start.
        wait: u32 = 20,
        /// Seconds until a round ends without a winner.
        round: u32 = 180,
    }
}

#[data]
enum Phase {
    Idle,
    Waiting,
    Running,
}

/// The whole game. All parts are copies that share the same values.
#[derive(Clone, Copy)]
struct Game {
    config: &'static Config,
    phase: Shared<Phase>,
    /// Who is still in, and where to bring them back.
    playing: Shared<Vec<(Player, Location)>>,
    bar: Shared<Option<BossBar>>,
}

impl Game {
    fn plays(self, p: Player) -> bool {
        self.playing.edit(|all| all.iter().any(|x| x.0 == p))
    }
    fn players(self) -> Vec<Player> {
        self.playing.get().into_iter().map(|x| x.0).collect()
    }
    fn tell(self, text: String) {
        self.players().iter().for_each(|p| p.message(&text));
    }

    fn build_floor(self) {
        let (a, b) = (FLOOR.offset(-SIZE, 0, -SIZE), FLOOR.offset(SIZE, 0, SIZE));
        overworld().fill(a, b, "snow_block");
    }

    fn join(self, player: Player) -> Result {
        if self.phase.get() == Phase::Running {
            return Err("A round is running, try again soon".into());
        }
        if self.plays(player) {
            return Err("You are already in".into());
        }
        self.playing.edit(|all| all.push((player, player.location())));
        broadcast(format!("&b{player} joined spleef! &7({})", self.players().len()));
        if self.phase.get() == Phase::Idle {
            self.phase.set(Phase::Waiting);
            self.build_floor();
            countdown(self.config.wait, move |left| match left {
                0 => self.start(),
                5 | 10 => self.tell(format!("&eSpleef starts in {left} seconds")),
                _ => {}
            });
        }
        Ok(())
    }

    fn start(self) {
        if self.players().len() < self.config.min_players {
            self.tell("&cNot enough players.".into());
            return self.finish();
        }
        self.phase.set(Phase::Running);
        for player in self.players() {
            let (x, z) = (random(-SIZE + 1..SIZE), random(-SIZE + 1..SIZE));
            player.teleport(FLOOR.offset(x, 1, z));
            player.set_gamemode(GameMode::Survival);
            player.title("&b&lSPLEEF", "&fBreak the floor!");
        }
        let time = self.config.round;
        let bar = boss_bar("&bSpleef").color("blue").show_all();
        self.bar.set(Some(bar));
        countdown(time, move |left| {
            if self.phase.get() != Phase::Running {
                return stop_this_timer();
            }
            bar.set_title(format!("&bSpleef &7- &f{left}s"));
            bar.set_progress(left as f32 / time as f32);
            self.show_scores();
            if left == 0 {
                self.tell("&eTime is up, nobody wins.".into());
                self.finish();
            }
        });
    }

    fn show_scores(self) {
        let players = self.players();
        for p in &players {
            let names = players.iter().map(|p| format!("&f {p}"));
            p.sidebar("&b&lSPLEEF", ["".to_string(), format!("&7Still in: &a{}", players.len())].into_iter().chain(names));
        }
    }

    /// Someone fell or left.
    fn out(self, player: Player) {
        let home = self.playing.edit(|all| Some(all.remove(all.iter().position(|x| x.0 == player)?).1));
        let Some(home) = home else { return };
        player.teleport(home);
        player.clear_sidebar();
        if self.phase.get() != Phase::Running {
            return;
        }
        self.tell(format!("&c{player} is out!"));
        if let [winner] = self.players()[..] {
            let wins: u32 = winner.load("wins").unwrap_or(0) + 1;
            winner.save("wins", &wins);
            broadcast(format!("&6&l{winner} won spleef! &7(win number {wins})"));
            winner.world().firework(winner, "star", &[0x55ffff, 0xffffff]);
            self.finish();
        }
    }

    fn finish(self) {
        self.phase.set(Phase::Idle);
        for (player, home) in self.playing.edit(std::mem::take) {
            player.teleport(home);
            player.clear_sidebar();
        }
        if let Some(bar) = self.bar.edit(Option::take) {
            bar.remove();
        }
    }
}

#[plugin(name = "Spleef")]
fn main(server: &mut Setup) {
    let game = Game { config: Config::load(), phase: shared(Phase::Idle), playing: shared(vec![]), bar: shared(None) };

    server.command("spleef", move |ctx| game.join(ctx.player()?)).description("Join a round of spleef");
    server.command("spleef top", |ctx| {
        let mut top: Vec<(String, u32)> = load_all_players("wins");
        top.sort_by_key(|(_, wins)| std::cmp::Reverse(*wins));
        for (i, (name, wins)) in top.iter().take(10).enumerate() {
            ctx.reply(format!("&e{}. &f{name} &7- {wins} wins", i + 1));
        }
    });

    server.on_block_break(move |e| {
        if game.plays(e.player) {
            e.cancel(); // no drops
            if e.block == "snow_block" && game.phase.get() == Phase::Running {
                e.block.break_block(false);
            }
        }
    });
    // one hit is enough
    server.on_hit_block(move |e| {
        if game.plays(e.player) && e.block == "snow_block" && game.phase.get() == Phase::Running {
            e.block.break_block(false);
        }
    });
    server.on_move(move |e| {
        if e.changed_block() && e.to.y < FLOOR.y as f64 - 2.0 && game.plays(e.player) && game.phase.get() == Phase::Running {
            game.out(e.player);
        }
    });
    server.on_damage(move |e| {
        if e.player().is_some_and(|p| game.plays(p)) {
            e.cancel();
        }
    });
    server.on_quit(move |e| game.out(e.player));
    server.on_stop(move || game.finish());
}
