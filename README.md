# Gourd

A Minecraft: Java Edition server written from scratch in Rust, with plugins. Work in progress; targets Minecraft 26.4.1.

## Run it

Download the launcher for your system from the [release page](https://github.com/SoloHandCoder/gourd/releases/latest), put it into an empty folder and start it. It installs the server there, keeps it up to date, and starts and stops it. Windows and macOS warn about an unknown developer the first time: [docs/LAUNCHER.md](docs/LAUNCHER.md) shows how to go on, step by step.

Or build it yourself:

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
