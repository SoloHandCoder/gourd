# Architecture

| Crate | What it does |
|---|---|
| `gourd-data` | Blocks, states, items, entities, registries, tags. Typed constants in `generated.rs`, tables parsed from `data/*.json` |
| `gourd-protocol` | Packet reader/builder, NBT, text, framing, item stacks |
| `gourd-world` | Chunks, `Generator` and `Storage` traits |
| `gourd-server` | The game, binary `gourd` |
| `gourd-bot` | Headless client and `TestServer` for integration tests |

## Threads

- **Network** (tokio, `net.rs`): handshake, status, login, configuration, framing. Once a player is in the world, packets go to the game thread over a channel. Sending is a non-blocking queue (`Conn`).
- **Game** (`server.rs`): owns `Server` and all state, 20 ticks per second. Everything in `gourd-server` outside `net.rs`/`auth.rs` runs here, so it takes `&mut Server` and needs no locks.
- **Workers** (rayon): chunk loading, generation, packet encoding.

## Conventions

- Systems are modules with free functions `tick(&mut Server)` and hooks, called from `Server::tick` and `play.rs`. Refer to entities by `EntityId`, look them up when needed; a plugin may have removed them after any `fire`.
- Change blocks with `Server::set_block`, hurt things with `survival::hurt`, spawn with `Server::spawn` / `mobs::spawn_mob` / `Server::drop_item`. They take care of clients, light, events.
- Entity state lives in `Body`; set fields and metadata, `track_entities` sends the differences at the end of the tick.
- `World::set_raw` skips updates; only for systems that do their own.
- Client input is untrusted: check ranges, reach and game mode. Return `Err` from packet handlers only for malformed packets, which disconnects the player.
- Behaviour follows vanilla. Constants come from `gourd-data` instead of being typed in.
- Tests: unit tests next to the code, integration tests with bots in `crates/gourd-bot/tests/<area>.rs`.
