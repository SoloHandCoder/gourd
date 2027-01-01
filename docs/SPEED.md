# Speed

## Measuring

`crates/gourd-bot/src/bin/load.rs` starts the server, lets bots play and reports how it coped:

```sh
cargo build --release
target/release/load spread20 cows      # some scenarios
target/release/load all                # everything, about 20 minutes
target/release/load                    # lists the scenarios
```

Bots always join in the same places and walk, build, dig, fight, open chests and chat in the same order for a `--seed`. What the server itself decides by chance (mobs, random ticks) still differs, and so does the time other programs take: repeat a run, compare old and new in turns, and look at the `cpu` numbers first.

| Option | |
|---|---|
| `--server FILE` | Another build of `gourd`, to compare two. Default: the one next to `load` |
| `--dir DIR` | Where the worlds go, `target/load` by default. The world of the `spread` and `settled` scenarios is made once and copied for each run; making it for 200 players takes about two minutes |
| `--seconds N` | How long to measure, 30 by default |
| `--players N`, `--view CHUNKS`, `--seed N` | Change the scenario |
| `--pause MS` | Time between two players joining |
| `--plugins DIR` | Load these plugins |
| `--disk` | Save flat and new worlds too; without it they stay in memory |
| `--short` | Leave out the phases |

A line shows the median, 95th and 99th percentile and longest tick in milliseconds, the same for the processor time of the game thread (`cpu`), ticks per second, the longest ticks while everybody joins and how long it took until all chunks in view had arrived, the processor time of the whole server (100 % is one core), memory, and what every player received. Below it are the phases of a tick, slowest first.

`GOURD_PROFILE=file gourd` writes the phases of every tick to a file, on any server; the format is described in `profile.rs`. In the game, `/tps` and `/tick query` say how ticks do.

`cargo run --release -p gourd-worldgen --example render -- 1 overworld 100 100 24 out.ppm` generates part of a world (seed, dimension, first chunk, chunks per side), prints the time per chunk and a hash of all blocks. A faster generator must print the same hash.

## Numbers

4 cores shared with the bots, view distance 10, simulation distance 8, 25 s each. "Before" is the first version with all features.

| | Median tick | 99 % | Memory | |
|---|---|---|---|---|
| 20 players walk and build | 27 → 10 ms | 43 → 22 ms | 790 → 570 MB | |
| 50 players | 96 → 35 ms | 159 → 61 ms | 1544 → 1050 MB | 10 → 20 tps |
| 100 players | 211 → 46-64 ms | 282 → 86-107 ms | 2740 → 1630 MB | 5 → 16-20 tps |
| 100 players around their homes | 210 → 31-42 ms | 290 → 57-74 ms | 2680 → 1260 MB | 5 → 20 tps |
| 50 players in one spot | 2.7 → 1.9 ms | 6.9 → 6.8 ms | | longest tick while they join 161 → 36 ms |
| 10 players fly over new land | 4.1 → 4.8 ms | 27 → 15 ms | | view complete after 33 → 12 s |
| 10 players at night | 15 → 5.1 ms | 25 → 15 ms | | |
| 500 cows | 2.8 → 2.0 ms | | | |
| A save every 10 s, 20 players | longest tick 1055 → 26 ms | | | |

Changes in 0.2.3, the average of two to three runs in turns with 0.2.2, and the 99 % of one run for the last three. The machine was busier than for the table above, so only compare the two columns:

| | 0.2.2 | 0.2.3 |
|---|---|---|
| Flowing water, 99 % | 24 ms | 19 ms |
| TNT, 99 % | 54 ms | 36 ms |
| Redstone with pistons, median | 8.5 ms | 2.9 ms |
| Memory, 20 players | 535 MB | 575 MB |
| Memory, 20 players, 90 s after making the land | 693 MB | 604 MB |
| Memory, 100 players around their homes | 1130 MB | 1320 MB |

The allocator is mimalloc 2 without huge pages. Version 3 was as fast and needed 50 to 100 MB more, and huge pages another 100 MB. `lto = "fat"` with one codegen unit gained 1 to 4 % and made builds take more than twice as long, so it stays off.

## What takes the time now

With many players it is the number of chunks and mobs around them: 100 players far apart are 18,000 chunks and 7,500 mobs. Finding places for new mobs is the largest part, then mobs thinking and moving, telling players about them, and random ticks. Terrain is made by the cores the tick leaves over, about 18 ms for a chunk. Large TNT chains and lakes that burst can still take 50 ms for a few ticks.
