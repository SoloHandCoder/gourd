# {{title}}

A plugin for the [Gourd](https://github.com/SoloHandCoder/gourd) Minecraft server.

## Build

From the folder of your server:

```bash
gourd build-plugin path/to/{{crate}}
```

This builds the plugin and copies it to `plugins/`. Then start the server, or run `/plugin reload` if it is already running.

Without the `gourd` command: `cargo build --release`, then copy `target/{{target}}/release/*.wasm` to `plugins/`. You need
the target once: `rustup target add {{target}}`.

## Next steps

`src/lib.rs` is the whole plugin. The guide with recipes is in
[docs/PLUGINS.md](https://github.com/SoloHandCoder/gourd/blob/main/docs/PLUGINS.md); `cargo doc --open` shows everything
the API can do.
