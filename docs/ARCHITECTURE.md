# Architecture

| Crate | What it does |
|---|---|
| `gourd-data` | Blocks, states, items, entities, registries, tags. Typed constants in `generated.rs`, tables parsed from `data/*.json` |
| `gourd-protocol` | Packet reader/builder, NBT, text, framing, item stacks |
| `gourd-world` | Chunks, `Generator` and `Storage` traits |
| `gourd-server` | The game, binary `gourd` |
| `gourd-plugin` | What plugins are written with; compiled to wasm. `gourd-plugin-macros` has its macros, `gourd-plugin-types` the messages between plugin and server |
| `gourd-bot` | Headless client and `TestServer` for integration tests |

## Threads

- **Network** (tokio, `net.rs`): handshake, status, login, configuration, framing. Once a player is in the world, packets go to the game thread over a channel. Sending is a non-blocking queue (`Conn`).
- **Game** (`server.rs`): owns `Server` and all state, 20 ticks per second. Everything in `gourd-server` outside `net.rs`/`auth.rs` runs here, so it takes `&mut Server` and needs no locks.
- **Tick helpers** (rayon): `near::pieces` and `World::ask` spread work over all entities or chunks. The helpers read the world and change one entity each; whatever concerns others is returned and done by the game thread afterwards, in a fixed order.
- **Chunks** (`jobs.rs`): loading, generation, light, packets. They have a low priority, so a tick doesn't wait for terrain. `net::Later` is a packet that is sent in its place in the queue once such a thread has finished it.
- **Storage** (`gourd-world/src/anvil.rs`): writes chunks; reads see what is still waiting. It uses all cores while somebody waits in `flush`.

## Speed

See [SPEED.md](SPEED.md) for how to measure. Ticks stay short because they don't look at everything:

- `near.rs`: `Near` are the chunks around players, `Nearby<T>` a small fact about each of them (how many blocks tick at random, what may spawn), `Crowd` the distance to the nearest player. Don't loop over all chunks, and don't compare every entity with every player.
- `Body::plain` says that an entity touches nothing but air and ordinary blocks, `Altered` until when that holds. A block that does something to those who touch it belongs into `SPECIAL` in `physics.rs`.
- A section of a chunk takes 0, 4, 8 or 16 bits per block (`gourd-world/src/chunk.rs`), and entities that don't change send nothing.
- Look up tags with `tagged!` and entity classes once per type instead of comparing names in code that runs for every entity.

## Plugins

See [PLUGINS.md](PLUGINS.md) for writing them. The host is `gourd-server/src/plugins/`.

- One host function takes a serialised `Request`, one guest function a `Call`. To add a feature: a variant in `gourd-plugin-types`, its answer in `plugins/api.rs`, a method in `gourd-plugin`. Variants are stored by position: add new ones at the end, or raise `ABI`.
- Events are listed once, in `for_each_event!`; both sides make their structs from it. `plugins/bridge.rs` converts them.
- A plugin is never entered twice. While it runs its instance is taken out of `Plugins`; events it causes reach others at once and itself afterwards, when they can't be changed or cancelled any more.
- Calls may take 2 s and 128 MB. A crash turns the plugin off and removes its commands, timers, bars, menus and holograms.
- A second host function, `io`, answers everything that doesn't need the game (files, sockets, workers, ciphers) on the calling thread, `plugins/io.rs`. A crash or unload closes all of it through `workers::Shared`.
- Workers (`workers.rs`) are further instances of the module with a thread and a mailbox. Sockets (`sockets.rs`) run on tokio and put into mailboxes; every queue has a limit. The game thread never waits for a worker, except up to a second at unload.
- Compiled plugins are kept in the cache folder of the user (`compiled.rs`), never next to the world: such a file runs without further checks.
- What the owner allows is in `permits.rs`, read again from `gourd.toml` whenever a plugin is loaded.
- Virtual players and clients with a translator (`connections.rs`) use the same `net::serve` or `net::play` as others, over a `Pipe` instead of a socket. The protocol number of the handshake decides, so native clients only pay for that comparison.
- Plugins that didn't subscribe to an event cost nothing; `Event::Move` isn't even serialised then.

## Conventions

- Systems are modules with free functions `tick(&mut Server)` and hooks, called from `Server::tick` and `play.rs`. Refer to entities by `EntityId`, look them up when needed; a plugin may have removed them after any `fire`.
- Change blocks with `Server::set_block`, hurt things with `survival::hurt`, spawn with `Server::spawn` / `mobs::spawn_mob` / `Server::drop_item`. They take care of clients, light, events.
- Entity state lives in `Body`; set fields and metadata, `track_entities` sends the differences at the end of the tick.
- `World::set_raw` skips updates; only for systems that do their own.
- Client input is untrusted: check ranges, reach and game mode. Return `Err` from packet handlers only for malformed packets, which disconnects the player.
- Behaviour follows vanilla. Constants come from `gourd-data` instead of being typed in.
- Tests: unit tests next to the code, integration tests with bots in `crates/gourd-bot/tests/<area>.rs`.
