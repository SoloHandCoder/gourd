# Gourd

A Minecraft: Java Edition server written from scratch in Rust, with plugins. Work in progress; targets Minecraft 26.4.1.

```bash
cargo run --release
```

The first start writes `gourd.toml`. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for how it is built.

Plugins are small Rust files with a few lines of code, see [docs/PLUGINS.md](docs/PLUGINS.md):

```bash
gourd new-plugin hello
gourd build-plugin hello
```

Not affiliated with Mojang or Microsoft. `data/` holds facts (ids, numbers, recipes) extracted from the official server by `tools/extract`.
