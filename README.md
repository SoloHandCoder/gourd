# Gourd

A Minecraft: Java Edition server written from scratch in Rust, with plugins. Work in progress; targets Minecraft 26.4.1.

## Run it

Download the launcher for your system from the [release page](https://github.com/SoloHandCoder/gourd/releases/latest), put it into an empty folder and start it. It installs the server there, keeps it up to date, and starts and stops it. Windows and macOS warn about an unknown developer the first time: [docs/LAUNCHER.md](docs/LAUNCHER.md) shows how to go on, step by step.

Or build it yourself:

```bash
cargo run --release
```

The first start writes `gourd.toml` and gets [Minecraft's own files](#minecrafts-own-files). See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for how it is built.

Players join without operator rights. Type `op YourName` in the server console to get them. Account login is on by default; for tests on your own computer, set `online_mode = false`.

## What works

- **Worlds:** generated Overworld, Nether and End with biomes, caves, structures and portals, saved in Minecraft's own format
- **Survival:** health, hunger, combat, crafting, furnaces, brewing, enchanting, trading, farming, fishing and sleeping
- **Mobs:** animals, monsters and villagers, plus the Ender Dragon and the Wither
- **Blocks:** redstone, pistons, hoppers, water and lava, crops, beacons, sculk and more
- **Progress:** advancements, statistics, recipes and maps
- **Commands:** nearly all of vanilla's, with tab completion, command blocks and functions
- **Plugins:** commands, events, menus, scoreboards, boss bars, timers and more, each in its own sandbox

## Your own Minecraft worlds

Put the world folder next to the server and write its name after `world_dir` in `gourd.toml`. Worlds saved by the official 26.4.1 server loaded and saved without losing anything in our tests, and opened in the official server again afterwards. **Still make a copy first.**

**Worlds of older versions** (1.2 and later) have to be upgraded once. The launcher asks when you start the server; without it, `gourd` asks in the terminal, or you run `gourd upgrade-world`. With your yes, which includes Mojang's [EULA](https://aka.ms/MinecraftEULA), Gourd downloads the official server, and Java if you have none that fits, and lets it upgrade a copy. The old world stays next to the new one as `<world>-backup-<version>`. Things from mods and data packs may get lost. [More about it](docs/LAUNCHER.md#worlds-of-older-versions)

Worlds of newer versions are refused and left untouched.

## What is missing

- Villagers don't sleep, harvest or ring bells, and don't call iron golems by gossip; raiders don't break doors or celebrate
- The sulfur cube's special movement for each kind of block
- The game rule `max_minecart_speed` (experimental in vanilla), and the commands `debug`, `jfr`, `perf`, `publish`, `unpublish` and `test`
- Java plugins and mods (Bukkit, Paper, Fabric) don't run here

100 players near their homes ran at full speed on 4 cores; players spread far apart cost more. [docs/SPEED.md](docs/SPEED.md) has the numbers and the tool to measure your own machine.

## Plugins

Plugins are small Rust files with a few lines of code, see [docs/PLUGINS.md](docs/PLUGINS.md):

```bash
gourd new-plugin hello
gourd build-plugin hello
```

## Minecraft's own files

Not affiliated with Mojang or Microsoft. A Minecraft server needs recipes, loot tables, advancements, texts, biomes, building templates and more. They belong to Mojang, so Gourd doesn't contain them: the installation, or else the first start, downloads the official server from Mojang (64 MB), checks it, takes out what is needed and keeps only that in the folder `minecraft-data` (0.6 MB). Mojang's [EULA](https://aka.ms/MinecraftEULA) applies to these files. `gourd setup` does this without starting the server.

**No internet on that computer?** Download the [official server.jar of 26.4.1](https://piston-data.mojang.com/v1/objects/20079a472e74225dc17f924ae69eb7710b372f58/server.jar) on another one, put it into the folder `minecraft-data` next to the server (make the folder if it's missing) and start again. It isn't needed any more afterwards.

What this repository does contain are tables of numbers and names that exist in no file of Mojang's, but only while the official server runs: ids, block shapes, hardness, item properties, sizes of mobs, climates of biomes. `tools/extract` reads them out, see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#minecrafts-data).

## License

[MIT](LICENSE). Minecraft's own files are not covered by it, see above.
