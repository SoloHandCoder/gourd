<p align="center"><img src="docs/images/gourd.svg" width="96" height="96" alt="The Gourd logo: an orange bottle gourd"></p>

<h1 align="center">Gourd</h1>

<p align="center">A Minecraft: Java Edition server written from scratch in Rust, with a launcher and plugins.</p>

<p align="center">
  <a href="https://github.com/SoloHandCoder/gourd/releases/latest"><img src="https://img.shields.io/github/v/release/SoloHandCoder/gourd?label=version&color=d2691e" alt="Newest version"></a>
  <img src="https://img.shields.io/badge/Minecraft-26.4.1-3f7d2c" alt="Minecraft 26.4.1">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-555555" alt="License: MIT"></a>
</p>

<p align="center"><a href="https://github.com/SoloHandCoder/gourd/releases/latest"><b>Download</b></a> · <a href="#install">Install</a> · <a href="#plugins">Plugins</a> · <a href="docs/LAUNCHER.md">Launcher guide</a> · <a href="docs/PLUGINS.md">Make a plugin</a></p>

![A hill full of pink cherry trees, in a world made by Gourd](docs/images/cherry-hill.png)

> [!NOTE]
> This is an early version. Expect bugs, and keep a copy of worlds that matter to you. [What is missing](#what-is-missing) says what doesn't work yet.

## Install

1. Make a new, empty folder and download the launcher into it:

   | Your computer | Download |
   |---|---|
   | Windows | [gourd-launcher-windows-x64.exe](https://github.com/SoloHandCoder/gourd/releases/latest/download/gourd-launcher-windows-x64.exe) |
   | Mac with an Apple chip (M1 or newer) | [gourd-launcher-macos-arm64.tar.gz](https://github.com/SoloHandCoder/gourd/releases/latest/download/gourd-launcher-macos-arm64.tar.gz) |
   | Mac with an Intel chip | [gourd-launcher-macos-x64.tar.gz](https://github.com/SoloHandCoder/gourd/releases/latest/download/gourd-launcher-macos-x64.tar.gz) |
   | Linux | [gourd-launcher-linux-x64.tar.gz](https://github.com/SoloHandCoder/gourd/releases/latest/download/gourd-launcher-linux-x64.tar.gz) |

   Unpack a `.tar.gz` file first.
2. Start it and click **Yes** twice: once to install the server, once to run it.
3. Join in Minecraft 26.4.1 with the address `localhost`.

Windows and macOS warn about an unknown developer the first time. The [launcher guide](docs/LAUNCHER.md#unknown-developer-warnings) shows how to go on. The Mac version is built automatically, and nobody has opened it on a real Mac yet.

**Good to know:** players join without operator rights. Type `op YourName` in the console to get them. For friends elsewhere, your router has to forward port 25565 (TCP).

## The launcher

It installs the server, keeps it up to date, and starts and stops it. You also see who is online, change the settings and get plugins there.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/launcher-console-light.png">
  <img src="docs/images/launcher-console.png" alt="The launcher: start and stop, the address to join, the players, and the console of the server">
</picture>

| Plugins with one click | Processor and memory |
|---|---|
| <picture><source media="(prefers-color-scheme: light)" srcset="docs/images/launcher-plugins-light.png"><img src="docs/images/launcher-plugins.png" alt="The page Discover plugins, with an Install button for each plugin"></picture> | <picture><source media="(prefers-color-scheme: light)" srcset="docs/images/launcher-stats-light.png"><img src="docs/images/launcher-stats.png" alt="The page Stats, with graphs of the last five minutes"></picture> |

## What works

| Part of the game | What there is |
|---|---|
| **Worlds** | generated Overworld, Nether and End with biomes, caves, structures and portals, saved in Minecraft's own format |
| **Survival** | health, hunger, combat, crafting, furnaces, brewing, enchanting, trading, farming, fishing and sleeping |
| **Mobs** | animals, monsters and villagers, plus the Ender Dragon and the Wither |
| **Blocks** | redstone, pistons, hoppers, water and lava, crops, beacons, sculk and more |
| **Progress** | advancements, statistics, recipes and maps |
| **Commands** | nearly all of vanilla's, with tab completion, command blocks and functions |
| **Plugins** | commands, events, menus, scoreboards, boss bars, timers and more, each in its own sandbox |

| A village in the taiga | A dappled forest |
|---|---|
| ![A village at a river](docs/images/village.png) | ![A dappled forest with red and orange poplars](docs/images/dappled-forest.png) |

| A snowy peak | A crimson forest in the Nether |
|---|---|
| ![A snowy mountain by the sea](docs/images/snowy-peak.png) | ![A crimson forest in the Nether](docs/images/crimson-forest.png) |

100 players near their homes ran at full speed on 4 cores. Players who are spread far apart cost more. [docs/SPEED.md](docs/SPEED.md) has the numbers, and the tool to measure your own machine.

## Plugins

In the launcher, open **Plugins**, then **Discover plugins**, and click **Install**:

| Plugin | What it does |
|---|---|
| [Skript](https://github.com/SoloHandCoder/gourd-skript) | your own commands, menus and events in plain English |
| [Simple Voice Chat](https://github.com/SoloHandCoder/gourd-simple-voice-chat) | players hear who is near |
| [ViaVersion](https://github.com/SoloHandCoder/gourd-viaversion) | older versions of Minecraft can join |
| [Geyser](https://github.com/SoloHandCoder/gourd-geyser) | Bedrock Edition can join, from phones, consoles and Windows |

**Make your own:** a plugin is a small Rust project with a few lines of code. [docs/PLUGINS.md](docs/PLUGINS.md) goes from nothing to a running plugin.

```bash
gourd new-plugin hello
gourd build-plugin hello
```

## Your own Minecraft worlds

Put the world folder next to the server, and write its name after `world_dir` in `gourd.toml`. In our tests, worlds of the official 26.4.1 server loaded and saved without losing anything, and opened in the official server again afterwards. **Still make a copy first.**

- **Worlds of older versions** (1.2 and later) have to be upgraded once. The launcher asks when you start the server. The old world stays next to the new one as `<world>-backup-<version>`. Things from mods and data packs may get lost.
- **Worlds of newer versions** are refused and left untouched.

<details>
<summary><b>How the upgrade works, and how to do it without the launcher</b></summary>

Without the launcher, `gourd` asks in the terminal, or you run `gourd upgrade-world`. With your yes, which includes Mojang's [EULA](https://aka.ms/MinecraftEULA), Gourd downloads the official server, and Java if you have none that fits, and lets it upgrade a copy. [More about it](docs/LAUNCHER.md#worlds-of-older-versions)

</details>

## What is missing

- Villagers don't sleep, harvest or ring bells, and don't call iron golems by gossip. Raiders don't break doors or celebrate.
- The sulfur cube's special movement for each kind of block.
- The game rule `max_minecart_speed` (experimental in vanilla), and the commands `debug`, `jfr`, `perf`, `publish`, `unpublish` and `test`.
- Java plugins and mods (Bukkit, Paper, Fabric) don't run here.

## Without the launcher

The [release page](https://github.com/SoloHandCoder/gourd/releases/latest) also has the server alone (`gourd-server-...`). Or build it yourself with [Rust](https://rustup.rs):

```bash
cargo run --release
```

The first start writes `gourd.toml` and gets [Minecraft's own files](#minecrafts-own-files). Account login is on by default. For tests on your own computer, set `online_mode = false`.

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains how Gourd is built.

## Minecraft's own files

A Minecraft server needs recipes, loot tables, advancements, texts, biomes, building templates and more. They belong to Mojang, so Gourd doesn't contain them. The installation, or else the first start, downloads the official server from Mojang (64 MB), checks it, and takes out what is needed. Only that is kept, in the folder `minecraft-data` (0.6 MB). Mojang's [EULA](https://aka.ms/MinecraftEULA) applies to these files.

<details>
<summary><b>No internet on that computer?</b></summary>

Download the [official server.jar of 26.4.1](https://piston-data.mojang.com/v1/objects/20079a472e74225dc17f924ae69eb7710b372f58/server.jar) on another one. Put it into the folder `minecraft-data` next to the server (make the folder if it's missing) and start again. It isn't needed any more afterwards.

`gourd setup` gets the files without starting the server.

</details>

<details>
<summary><b>What this repository does contain</b></summary>

Tables of numbers and names that exist in no file of Mojang's, but only while the official server runs: ids, block shapes, hardness, item properties, sizes of mobs, climates of biomes. `tools/extract` reads them out, see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#minecrafts-data).

</details>

## License

[MIT](LICENSE). Minecraft's own files are not covered by it, see above.

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.
