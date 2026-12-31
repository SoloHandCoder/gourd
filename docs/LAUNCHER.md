# The launcher

A small program that installs the Gourd server, keeps it up to date and runs it.

## Get started

1. Make a new, empty folder, for example `Gourd` in your documents. Everything goes in there.
2. Download the launcher from the [release page](https://github.com/SoloHandCoder/gourd/releases/latest) into that folder:

   | Your computer | File |
   |---|---|
   | Windows | `gourd-launcher-windows-x64.exe` |
   | Mac with an Apple chip (M1 or newer) | `gourd-launcher-macos-arm64.tar.gz` |
   | Mac with an Intel chip | `gourd-launcher-macos-x64.tar.gz` |
   | Linux | `gourd-launcher-linux-x64.tar.gz` |

   A `.tar.gz` file has to be unpacked first: double-click it, and put the `gourd-launcher` in it into your folder.
3. Start the launcher. The first time, your system warns you, see below.
4. It tells you what it will install and where, and that Minecraft's own files are downloaded from Mojang, whose [EULA](https://aka.ms/MinecraftEULA) applies to them. Click **Yes** or press **Y**. **No** quits and leaves nothing behind.
5. Click **Yes** again to run the server. When it says `Done! Online in ... ms`, join in Minecraft with the address `localhost`.

### "Unknown developer" warnings

Windows and macOS warn about every program whose author hasn't paid for a certificate. Gourd has none. Only go on if you downloaded the file from the release page above.

- **Windows:** "Windows protected your PC" appears. Click **More info**, then **Run anyway**. When the server starts for the first time, the firewall may ask too: allow it for private networks, or others can't join.
- **macOS:** a message says that the launcher can't be opened. Close it, open **System Settings > Privacy & Security**, scroll down and click **Open Anyway**. Or type `xattr -d com.apple.quarantine ` in the Terminal (with a space at the end), drag the launcher into the Terminal window and press Enter. A Terminal window stays open next to the launcher, that is normal.
- **Linux:** no warning. If a double-click does nothing, run `./gourd-launcher` in a terminal.

## What it does

**At every start** it looks for a newer version. If there is one, it shows both version numbers and asks. With **No** you keep yours. Without internet it says so, and you can run what is installed.

**An update** replaces the server and the launcher. Worlds, settings, plugins and player data are not touched. The old server is kept until the new one is downloaded, checked and in place, and it is put back if something fails. The launcher then asks whether to restart itself, because the running one is still the old one. There are no updates while the server runs. Making a copy of the `world` folder before an update is still a good idea.

**Minecraft's own files** (recipes, texts, buildings and so on) belong to Mojang and are not part of Gourd. The installation downloads the official server from Mojang (64 MB), and the new server takes out what it needs and keeps it in the folder `minecraft-data` (0.6 MB). An update does this again only if the new version needs other files. If the folder is deleted or damaged, the server repairs it at its next start. If the download fails, nothing is installed or updated, and the message says how to put the file there by hand.

**Stop** saves the world first. Closing the window while the server runs asks, then does the same. If stopping takes unusually long, you can end the server by force, which loses everything since the last save.

**Settings** are written to `gourd.toml`. Your comments and all other settings in there stay. The server reads them when it starts, so the launcher offers a restart.

**Plugins** lists what is in the plugins folder:

- **Discover plugins** shows the plugins that are made for Gourd. One click on **Install** downloads the newest version, checks it, puts it into the plugins folder and writes the rights it needs into `gourd.toml`. The page says before what those are. A running server loads the plugin at once.
- **Config** shows the settings of a plugin, with their explanations. They are written to `config.toml` in the folder of the plugin; your comments stay. Afterwards the launcher offers to reload the plugin.
- **Show tab** is there for plugins that have a tab of their own for the launcher, and adds it next to Stats. Without it the tab stays hidden.

**Stats** shows how much of your computer the server uses: processor (CPU) and memory (RAM), now and over the last five minutes, and how long it has been online. 100 % is the whole processor with all its cores, like in the Windows task manager. Point at a graph to see the value at that time.

**Friends** in the same network use the second address in the launcher. For friends elsewhere, your router has to forward port 25565 (TCP) to your computer; they join with your public address.

### Worlds of older versions

If the world was saved by an older version of Minecraft, a window asks whether to upgrade it. After **Yes** the launcher does everything, and then starts the server:

1. It downloads the official Minecraft server from Mojang (64 MB), and Java (about 120 MB) if your computer has none that fits. **Yes** also means that you accept Mojang's [EULA](https://aka.ms/MinecraftEULA), because the official server only runs then.
2. The official server upgrades a **copy** of the world, and finishes all places where players were. Nobody can join it meanwhile.
3. If Gourd can open the result, the new world takes the place of the old one. Everything that was downloaded for this is deleted.

Good to know:

- **Your old world is kept** in a folder next to the new one, for example `world-backup-1.20.4`. Delete it when you are sure that all is well.
- **Until the very end your world stays as it is.** If you cancel, the computer turns off, or something fails, the next start asks again.
- **It takes a while:** small worlds need a minute or two, large ones hours. It needs free space for about three times the size of the world.
- Things from **mods and data packs** may get lost.
- Gourd's new land doesn't always fit to the old land. Expect straight edges where they meet.
- Worlds of **Paper and Spigot** have the Nether and the End in folders of their own (`world_nether`, `world_the_end`). These are not taken over; the question says so.
- Worlds of **newer** versions can't be used.

Without the launcher, `gourd` asks the same in the terminal. `gourd upgrade-world --yes` does it without a question, for servers where nobody can answer. If the official server fails, everything it said is in `world-upgrade.log`.

### Without a window

`gourd-launcher --terminal` asks the same questions as text and then shows the server's own console. This also happens by itself where no window can be opened, for example on a rented server. `--folder <folder>` uses another folder, `--help` shows all options.

### If something goes wrong

The launcher shows the reason next to the Start button, for example that the port is in use. The console has the details. To remove Gourd, delete the folder; nothing is stored elsewhere.

## Is the download safe?

Downloads use HTTPS, and each file is compared with the SHA-256 sum in `SHA256SUMS` of the same release. This finds broken and incomplete downloads. It does **not** protect against somebody who takes over the GitHub account: they could replace the sums as well.

## For the owner: making a release

1. Set the new version in **both** `Cargo.toml` (`[workspace.package]`) and `launcher/Cargo.toml`. Run `cargo check` in both folders so that both `Cargo.lock` files follow, and commit.
2. Push that commit to `main`. On GitHub open **Actions**, choose **Release** on the left, then **Run workflow**. Pushing a tag like `v0.2.0` does the same.
3. The workflow [`release.yml`](../.github/workflows/release.yml) builds everything and runs the tests of the launcher, then makes a **draft** release. It stops if the two versions, or the tag, differ. Running it again replaces the draft.
4. Look at the draft, then run the workflow [`publish.yml`](../.github/workflows/publish.yml) with its version and a few lines about what is new (the launcher shows notes up to 1200 characters). Clicking **Publish** in the draft does the same. Only then do launchers see it. A version with a hyphen like `v0.2.0-beta.1` becomes a pre-release, which launchers ignore.

The repository must be public, because launchers have no login. While it is private, they say that there is no published version. Building in a private repository also uses up the free minutes of GitHub Actions, on macOS and Windows several times as fast.

A release has these files. The launcher depends on their names:

- `gourd-server-<system>.tar.gz` with only `gourd` (`gourd.exe`) in it
- `gourd-launcher-<system>.tar.gz` with only `gourd-launcher` in it, or `gourd-launcher-windows-x64.exe`
- `SHA256SUMS`, as `sha256sum` writes it

`<system>` is `windows-x64`, `linux-x64`, `macos-arm64` or `macos-x64`.

## For developers

The launcher is a separate workspace in `launcher/`, so the server builds without it. It shares no code with the server and relies on this:

- `gourd --version` prints `gourd <version> for Minecraft <version>`
- `gourd setup` gets Minecraft's own files if they are missing, without touching those of other versions in `minecraft-data`. It prints a line that starts with `Downloading` if it has to download, and then its progress in lines like `40 %`. If it fails, it says why in one line that starts with `Error: Minecraft's own files`
- `gourd init` writes `gourd.toml` if it is missing, and fails if the file can't be read
- the console lines `Done! Online in <n> ms`, `Stopping`, `<name> joined from <address>`, `<name> left`, and the answer to `list`
- `GOURD_LAUNCHER` is a random word. Lines on the console that begin with the byte 1, this word and a space are JSON messages about plugins and their tabs, in both directions. They are in `launcher/src/tabs.rs` and `crates/gourd-server/src/plugins/launcher.rs`; what one side doesn't know, it ignores. A launcher that only sets `1` gets none of them
- a plugin has the text `gourd.plugin` between two bytes 1 in its file, then its name, version, author and description on a line each, up to the next byte 1
- the console commands `plugin load <file>` and `plugin reload <name>`
- `gourd` ends with the code 26 if the world has to be upgraded first
- `gourd upgrade-world --plan` prints what an upgrade would do as JSON in its last line, or `null` if there is nothing to do. The fields are in `launcher/src/upgrade.rs`; `problem` says why it can't work
- `gourd upgrade-world --yes` does it, with a yes to the EULA. It prints lines like `[4/6] Upgrading the copy` and `40 %`, and what follows the last step is for the user. If it fails, the reason is in a line that starts with `Error: `
- with `GOURD_LAUNCHER` set, an upgrade is cancelled when its input ends, and cleans up
- with `GOURD_LAUNCHER` set, the server stops when its input ends, so it doesn't outlive a launcher that crashed

```bash
cd launcher
cargo test
# the server in this test downloads Minecraft's own files, unless GOURD_DATA_DIR names a folder that has them
GOURD_TEST_SERVER=../target/debug/gourd GOURD_TEST_PLUGIN=<path>/launcher_tab.wasm cargo test --test real_server -- --ignored
```

`--releases <url>` or `GOURD_RELEASES_URL` makes it look for `<url>/releases/latest` instead of GitHub; the answer has the format of the GitHub API.

Plugins that can be installed with one click are in `OFFERS` in `launcher/src/plugins.rs`. Each needs a repository with a published release that has the `.wasm` file.
