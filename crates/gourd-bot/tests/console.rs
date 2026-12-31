//! Commands of the console, on a server without players and without a network.
use gourd_bot::test_config;
use gourd_server::Server;
use gourd_world::Dim;

struct Console(Server);
impl Console {
    fn new() -> Self {
        let mut s = Server::start(test_config()).unwrap();
        for c in [(0, 0), (1, 0), (0, 1), (1, 1), (-1, 0), (0, -1), (-1, -1)] {
            s.load_chunk_now(Dim::Overworld, c);
        }
        let mut c = Console(s);
        c.0.tick();
        c.run("gamerule max_command_forks 1000");
        c
    }
    fn run(&mut self, line: &str) -> String {
        self.0.run_captured(line).trim_end().to_owned()
    }
    /// Every line answers what is behind the arrow; `...` at the end stands for more.
    #[track_caller]
    fn all(&mut self, lines: &str) {
        let mut wrong = vec![];
        for l in lines.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (line, want) = l.split_once(" => ").unwrap_or((l.trim_end_matches(" =>"), ""));
            let start = std::time::Instant::now();
            let got = self.run(line).replace('\n', " | ");
            if start.elapsed().as_millis() > 300 {
                println!("SLOW {line} {:?}", start.elapsed());
            }
            let ok = want.strip_suffix("...").map_or(got == want, |start| got.starts_with(start));
            if !ok {
                wrong.push(format!("/{line}\n   wanted {want}\n   got    {got}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }
}

#[test]
fn scores() {
    let mut c = Console::new();
    c.all(
        r#"
        scoreboard objectives list => There are no objectives
        scoreboard objectives add a dummy "First" => Created new objective [First]
        scoreboard objectives add a dummy => An objective already exists by that name
        scoreboard objectives add b dummy => Created new objective [b]
        scoreboard objectives add c nope => Unknown criterion 'nope'...
        scoreboard players set x a 7 => Set [First] for x to 7
        scoreboard players add x a 3 => Added 3 to [First] for x (now 10)
        scoreboard players operation y b = x a => Set [b] for y to 10
        scoreboard players operation y b *= x a => Set [b] for y to 100
        scoreboard players operation y b %= x a => Set [b] for y to 0
        scoreboard players get y b => y has 0 [b]
        scoreboard players get z b => Can't get value of b for z; none is set
        execute if score x a matches 5.. run scoreboard players set z b 1 => Set [b] for z to 1
        execute if score x a matches ..5 run scoreboard players set z b 2 =>
        execute if score x a > z b => Test passed
        execute unless score x a > z b => Test failed
        execute store result score len a run data get storage s:t l => Found no elements matching l
        data merge storage s:t {l:[1,2,3],n:{k:"v"}} => Modified storage s:t
        execute store result score len a run data get storage s:t l => Storage s:t has the following contents: [1, 2, 3]
        scoreboard players get len a => len has 3 [First]
        scoreboard players reset x => Reset all scores for x
        scoreboard objectives setdisplay sidebar a => Set display slot sidebar to show objective [First]
        scoreboard objectives setdisplay sidebar a => Nothing changed. That display slot is already showing that objective
        scoreboard objectives remove a => Removed objective [First]
        scoreboard players set x a 1 => Unknown scoreboard objective 'a'...
        team add red => Created team [red]
        team modify red color red => Updated the color for team [red] to red
        team join red Foo => Added Foo to team [red]
        team join red Bar => Added Bar to team [red]
        team list red => Team [red] has 2 member(s): Bar, Foo
        team empty red => Removed 2 member(s) from team [red]
        team remove red => Removed team [red]
        team remove red => Unknown team 'red'...
        "#,
    );
}

#[test]
fn execute() {
    let mut c = Console::new();
    c.all(
        r#"
        setblock 1 100 1 stone => Changed the block at 1, 100, 1
        setblock 1 100 1 stone => Could not set the block
        execute if block 1 100 1 stone => Test passed
        execute if block 1 100 1 #minecraft:logs => Test failed
        execute unless block 1 100 1 dirt run setblock 1 101 1 dirt => Changed the block at 1, 101, 1
        execute positioned 1 100 1 run setblock ~ ~2 ~ glass => Changed the block at 1, 102, 1
        execute positioned 1.9 100.2 1.9 align xyz run setblock ~1 ~ ~ glass => Changed the block at 2, 100, 1
        execute in the_nether run worldborder get => The world border is currently 59999968 block(s) wide
        execute if dimension overworld => Test passed
        execute if dimension the_end => Test failed
        execute if loaded 0 0 0 => Test passed
        execute if loaded 5000 0 5000 => Test failed
        execute if biome 0 0 0 plains => Test passed
        execute if blocks 1 100 1 1 100 1 1 101 1 all => Test failed
        execute if entity @e => Test failed
        summon armor_stand 3 100 3 {Tags:["t"],CustomName:"Bob",NoGravity:1b} => Summoned new Bob
        summon armor_stand 6 100 3 {Tags:["t","far"],NoGravity:1b,ArmorItems:[]} => Summoned new Armor Stand
        execute if entity @e[tag=t] => Test passed. Count: 2
        execute if entity @e[tag=!far] => Test passed. Count: 1
        execute if entity @e[nbt={Tags:["far"]}] => Test passed. Count: 1
        execute if entity @e[type=armor_stand,name=Bob,limit=1] => Test passed. Count: 1
        execute if entity @e[type=#minecraft:skeletons] => Test failed
        execute as @e[tag=t] at @s run setblock ~ ~5 ~ stone => Changed the block at 3, 105, 3 | Changed the block at 6, 105, 3
        execute positioned 6 100 3 as @e[tag=t,sort=nearest,limit=1] run tag @s add near => Added tag 'near' to Armor Stand
        execute positioned 6 100 3 if entity @e[distance=..1] => Test passed. Count: 1
        execute as @e[tag=near] run data get entity @s Pos[0] => Armor Stand has the following entity data: 6.5d
        execute as @e[tag=near] at @s rotated 90 0 positioned ^ ^ ^1 run summon marker ~ ~ ~ {Tags:["m"]} => Summoned new Marker
        data get entity @e[tag=m,limit=1] Pos[0] 10 => Pos[0] on Marker after scale factor of 10.00 is 55
        execute summon marker run tag @s add new => Added tag 'new' to Marker
        execute facing 0 100 0 facing entity @e[tag=m,limit=1] eyes anchored eyes run tag @e[tag=m] list => Marker has 1 tag(s): m
        execute if items entity @e[tag=near] armor.* * => Test failed
        item replace entity @e[tag=near] armor.head with diamond_helmet[enchantments={protection:2}] => Replaced 1 slot(s) on Armor Stand with [Diamond Helmet]
        execute if items entity @e[tag=near] armor.* diamond_helmet => Test passed. Count: 1
        execute if items entity @e[tag=near] armor.* *[enchantments~[{enchantments:protection,levels:{min:3}}]] => Test failed
        item replace entity @e[tag=near] armor.head with air => Replaced 1 slot(s) on Armor Stand with [Air]
        execute if items entity @e[tag=near] armor.* * => Test failed
        execute on vehicle run say hi =>
        ride @e[tag=m,limit=1] mount @e[tag=near,limit=1] => Marker started riding Armor Stand
        execute as @e[tag=m] on vehicle run tag @s list => Armor Stand has 3 tag(s): far, near, t
        ride @e[tag=m,limit=1] dismount => Marker stopped riding Armor Stand
        kill @e[tag=t] => Killed 2 entities
        execute as => Unknown or incomplete command...
        execute if score => Unknown or incomplete command...
        kill @e[foo=1] => Unknown option 'foo'...
        kill @e[distance=-1] => Distance cannot be negative...
        "#,
    );
}

#[test]
fn data() {
    let mut c = Console::new();
    c.all(
        r#"
        setblock 1 100 1 chest => Changed the block at 1, 100, 1
        item replace block 1 100 1 container.4 with stone 5 => Replaced 1 slot(s) at 1, 100, 1 with [Stone]
        data get block 1 100 1 Items[0].count => 1, 100, 1 has the following block data: 5
        data modify block 1 100 1 Items[0].count set value 7 => Modified block data of 1, 100, 1
        data get block 1 100 1 Items[{id:"minecraft:stone"}].count 2 => Items[{id:"minecraft:stone"}].count on block 1, 100, 1 after scale factor of 2.00 is 14
        data modify storage a:b list set value [1,2] => Modified storage a:b
        data modify storage a:b list append value 3 => Modified storage a:b
        data modify storage a:b list insert 0 value 0 => Modified storage a:b
        data modify storage a:b n set from block 1 100 1 Items[0].id => Modified storage a:b
        data modify storage a:b s set string storage a:b n 10 => Modified storage a:b
        data get storage a:b => Storage a:b has the following contents: {list: [0, 1, 2, 3], n: "minecraft:stone", s: "stone"}
        data modify storage a:b s set value "stone" => Nothing changed. The specified properties already have these values
        data remove storage a:b list[0] => Modified storage a:b
        data get storage a:b list[-1] => Storage a:b has the following contents: 3
        data get storage a:b nope => Found no elements matching nope
        data get block 1 90 1 => The target block is not a block entity
        data merge entity @a {} => Only one entity is allowed...
        tellraw @a {storage:"a:b",nbt:"n"} => No player was found
        loot insert 1 100 1 loot blocks/dirt => Dropped 1 [Dirt]
        setblock 5 100 5 furnace{cooking_time_spent:3s} => Changed the block at 5, 100, 5
        data get block 5 100 5 cooking_time_spent => 5, 100, 5 has the following block data: 3s
        "#,
    );
}

#[test]
fn worlds() {
    let mut c = Console::new();
    c.all(
        r#"
        fill 0 100 0 3 102 3 stone => Successfully filled 48 block(s)
        fill 0 100 0 3 102 3 glass hollow => Successfully filled 48 block(s)
        fill 0 100 0 3 102 3 dirt replace glass => Successfully filled 44 block(s)
        fill 0 100 0 3 102 3 dirt keep => Successfully filled 4 block(s)
        fill 0 0 0 1000 100 1000 stone => Too many blocks in the specified area (maximum 32768, but specified 101202101)
        clone 0 100 0 1 101 1 8 100 8 => Successfully cloned 8 block(s)
        clone 0 100 0 1 101 1 8 100 8 filtered stone => No blocks were cloned
        clone 0 100 0 1 101 1 1 100 1 => The source and destination areas cannot overlap
        clone 0 100 0 1 101 1 1 100 1 replace force => Successfully cloned 8 block(s)
        clone 8 100 8 9 101 9 12 100 12 masked move => Successfully cloned 8 block(s)
        execute if block 8 100 8 air => Test passed
        fillbiome 0 0 0 8 8 8 desert => ...
        execute if biome 2 2 2 desert => Test passed
        worldborder set 100 => Set the world border to 100.0 block(s) wide
        worldborder set 100 => Nothing changed. The world border is already that size
        worldborder add 10 1s => Growing the world border to 110.0 block(s) wide over 1.00 second(s)
        worldborder center 10 10 => Set the center of the world border to 10.50, 10.50
        worldborder warning distance 3 => Set the world border warning distance to 3 block(s)
        forceload add 0 0 20 20 => Marked 4 chunks in minecraft:overworld from [0, 0] to [1, 1] to be force loaded
        forceload query 0 0 => Chunk at [0, 0] in minecraft:overworld is marked for force loading
        forceload remove all => Unmarked all force loaded chunks in minecraft:overworld
        time set noon => ...
        time query day => ...
        weather rain => Set the weather to rain
        gamerule pvp => Game rule pvp is currently set to true
        gamerule pvp false => Game rule pvp is now set to false
        bossbar add a:b "Hi" => Created custom bossbar [Hi]
        bossbar set a:b value 50 => Custom bossbar [Hi] has changed value to 50
        bossbar set a:b style notched_6 => Custom bossbar [Hi] has changed style
        bossbar get a:b value => Custom bossbar [Hi] has a value of 50
        bossbar list => There are 1 custom bossbar(s) active: [Hi]
        bossbar remove a:b => Removed custom bossbar [Hi]
        bossbar remove a:b => No bossbar exists with the ID 'a:b'
        locate structure village => ...
        locate poi home => ...
        spreadplayers 0 0 1 5 false @e => No entity was found
        random value 5..5 => The range of the random value must be at least 1
        random roll 3..3 => ...
        random reset * => ...
        tick query => ...
        tick rate 40 => Set the target tick rate to 40.0 per second
        tick rate 20 => Set the target tick rate to 20.0 per second
        tick freeze => The game is frozen
        tick step 3 => Stepping 3 tick(s)
        tick unfreeze => The game is running normally
        attribute @e minecraft:scale get => Only one entity is allowed...
        function no:thing => Unknown function 'no:thing'
        schedule clear a:b => No schedules with ID a:b
        place feature nothing 8 100 8 => Failed to place feature
        stopwatch create a:s => Created stopwatch 'a:s'
        stopwatch create a:s => Stopwatch 'a:s' already exists
        execute if stopwatch a:s ..100 => Test passed
        help seed => /seed - Shows...
        seed => Seed: [1]
        list => There are 0 of a max of 20 players online:
        "#,
    );
}

#[test]
fn features() {
    let mut c = Console::new();
    for i in 0..25 {
        c.0.load_chunk_now(Dim::Overworld, (i % 5 - 2, i / 5 - 2));
    }
    c.all(
        r#"
        place feature minecraft:oak 8 -60 8 => Placed "minecraft:oak" at 8, -60, 8
        execute if block 8 -60 8 oak_log => Test passed
        place feature birch 4 -60 4 => Placed "minecraft:birch" at 4, -60, 4
        execute if block 4 -60 4 birch_log => Test passed
        place feature oak 8 318 8 => Failed to place feature
        place feature oak 5000 -60 8 => That position is not loaded
        "#,
    );
}

#[test]
fn item_attributes() {
    let mut c = Console::new();
    c.all(
        r#"
        summon zombie 8 -60 8 {NoAI:1b,PersistenceRequired:1b} => Summoned new Zombie
        attribute @n[type=zombie] attack_damage get => The value of attribute Attack Damage for entity Zombie is 3.0
        item replace entity @n[type=zombie] weapon.mainhand with stick[attribute_modifiers=[{type:"attack_damage",id:"a:b",amount:7,operation:"add_value",slot:"mainhand"}]] => Replaced...
        attribute @n[type=zombie] attack_damage get => The value of attribute Attack Damage for entity Zombie is 10.0
        item replace entity @n[type=zombie] weapon.mainhand with air => Replaced...
        attribute @n[type=zombie] attack_damage get => The value of attribute Attack Damage for entity Zombie is 3.0
        "#,
    );
}

/// A place for a world that goes away with the test.
struct Folder(std::path::PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let f = std::env::temp_dir().join(format!("gourd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&f);
        std::fs::create_dir_all(&f).unwrap();
        Folder(f)
    }
    fn write(&self, path: &str, text: &str) {
        let p = self.0.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    fn start(&self) -> Console {
        let mut s = Server::start(gourd_server::Config { world_dir: self.0.to_str().unwrap().into(), ..test_config() }).unwrap();
        s.load_chunk_now(Dim::Overworld, (0, 0));
        s.tick();
        Console(s)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn functions() {
    let f = Folder::new("functions");
    f.write("datapacks/p/pack.mcmeta", r#"{"pack":{"min_format":107,"max_format":107,"description":"x"}}"#);
    let w = |name: &str, text: &str| f.write(&format!("datapacks/p/data/{name}"), text);
    w("minecraft/tags/function/load.json", r#"{"values":["t:load"]}"#);
    w("minecraft/tags/function/tick.json", r#"{"values":["t:tick"]}"#);
    w("t/function/load.mcfunction", "# comment\nscoreboard objectives add n dummy\nscoreboard players set load n 1\n");
    w("t/function/tick.mcfunction", "scoreboard players add tick n 1");
    w("t/function/give_back.mcfunction", "return run scoreboard players get load n");
    w("t/function/early.mcfunction", "scoreboard players set e n 1\nreturn 5\nscoreboard players set e n 2");
    w("t/function/fails.mcfunction", "return fail");
    w("t/function/count.mcfunction", "scoreboard players add c n 1\nexecute if score c n matches ..99 run function t:count");
    w("t/function/macro.mcfunction", "$scoreboard players set $(who) n $(value)\nscoreboard players add m n \\\n  1");
    w("t/function/broken.mcfunction", "say hi\nnot a command");
    w("t/function/later.mcfunction", "scoreboard players set later n 1");
    // these call each other for ever, until the limit
    w("t/function/loop.mcfunction", "execute if function t:loop run seed");
    w("t/function/back.mcfunction", "scoreboard players add back n 1\nreturn run function t:back");
    w("t/predicate/yes.json", r#"{"type":"minecraft:random_chance","chance":1}"#);
    let mut c = f.start();
    c.all(
        r#"
        scoreboard players get load n => load has 1 [n]
        execute store result score r n run function t:give_back => Running function t:give_back | Function t:give_back returned 1
        scoreboard players get r n => r has 1 [n]
        execute store result score r n run function t:early => Running function t:early | Function t:early returned 5
        scoreboard players get r n => r has 5 [n]
        scoreboard players get e n => e has 1 [n]
        execute store success score r n run function t:fails => Running function t:fails | Function t:fails returned 0
        scoreboard players get r n => r has 0 [n]
        execute if function t:give_back run seed => Seed: [1]
        execute if function t:fails run seed =>
        scoreboard players set c n 0 => Set [n] for c to 0
        function t:count => Running function t:count
        scoreboard players get c n => c has 100 [n]
        function t:macro {who:"m",value:4} => Running function t:macro
        scoreboard players get m n => m has 5 [n]
        function t:macro => Failed to instantiate function t:macro...
        function t:broken => Unknown function 't:broken'
        execute if predicate t:yes => Test passed
        schedule function t:later 3t => Scheduled function 't:later' in 3 tick(s) at gametime 4
        scoreboard players get later n => Can't get value of n for later; none is set
        datapack list => ...
        function t:loop => Running function t:loop
        function t:back => Running function t:back
        scoreboard players get back n => back has 32768 [n]
        "#,
    );
    // functions stand still together with the world
    let count = |c: &mut Console| c.run("scoreboard players get tick n");
    c.run("tick freeze");
    let before = count(&mut c);
    (0..5).for_each(|_| c.0.tick());
    assert_eq!(count(&mut c), before);
    c.run("tick unfreeze");
    let before: i32 = c.run("scoreboard players get tick n").split(' ').nth(2).unwrap().parse().unwrap();
    (0..5).for_each(|_| c.0.tick());
    c.all(&format!("scoreboard players get tick n => tick has {} [n]\nscoreboard players get later n => later has 1 [n]", before + 5));
    c.run("bossbar add a:b \"Saved\"");
    c.run("data merge storage a:b {x:1}");
    c.run("worldborder set 77");
    c.run("team add t");
    c.0.save_all();
    drop(c);
    f.start().all(
        r#"
        bossbar list => There are 1 custom bossbar(s) active: [Saved]
        data get storage a:b x => Storage a:b has the following contents: 1
        worldborder get => The world border is currently 77 block(s) wide
        team list => There are 1 team(s): [t]
        scoreboard players get later n => later has 1 [n]
        "#,
    );
}

#[test]
fn damage_from_a_place() {
    let mut c = Console::new();
    for (from, east) in [("-3 100 0", true), ("~3 ~ ~", false)] {
        c.run("summon zombie 0 100 0 {NoAI:1b,Tags:[z]}");
        c.all(&format!("execute as @e[tag=z] at @s run damage @s 1 mob_attack at {from} => Applied 1.0 damage to Zombie"));
        let speed = c.run("data get entity @e[tag=z,limit=1] Motion[0]");
        let speed: f64 = speed.rsplit(' ').next().unwrap().trim_end_matches('d').parse().unwrap();
        assert!(speed.abs() > 0.1 && (speed > 0.0) == east, "{speed}");
        c.run("kill @e[tag=z]");
        c.0.tick();
    }
}

/// Numbers that once stopped the server or kept it busy for ever.
#[test]
fn absurd_numbers() {
    let mut c = Console::new();
    let huge = "9".repeat(400);
    c.run("summon cow 0 100 0 {Tags:[c],Motion:[1e300d,-1e300d,1e9d]}");
    c.0.tick();
    c.run("summon cow 0 100 0 {Passengers:[{id:cow,Pos:[1e300d,1e300d,0d],Tags:[c]}]}");
    c.0.tick();
    c.all("execute if entity @e[tag=c] => Test passed. Count: 2");
    c.run("give @a stone 2147483647");
    c.all("gamerule max_block_modifications 0 => Integer must not be less than 1: found 0");
    c.run(r#"loot spawn 0 100 0 loot {pools:[{rolls:2147483647,entries:[{type:"item",name:"stone"}]}]}"#);
    c.0.tick();
    c.run(&format!("spreadplayers 0 0 0 {huge} false @e[tag=c]"));
    c.run(&format!("spreadplayers {huge} 0 {huge} {huge} false @e[tag=c]"));
    c.0.tick();
}

#[test]
fn tick_query_has_all_numbers() {
    let mut c = Console::new();
    let said = c.run("tick query");
    assert!(said.contains("Target tick rate: 20.0 per second") && said.contains("ms (Target: 50.0ms)") && !said.contains(" ms"), "{said}");
}

#[test]
fn biomes_of_real_land() {
    let mut s = Server::start(gourd_server::Config { world_type: "normal".into(), ..test_config() }).unwrap();
    let out = s.run_captured("execute positioned 0 64 0 run locate biome minecraft:taiga");
    assert!(out.starts_with("The nearest minecraft:taiga is at ["), "{out}");
    let (x, z) = {
        let mut n = out.split('[').nth(1).unwrap().split(']').next().unwrap().split(", ").map(|n| n.parse::<i32>().unwrap_or(0));
        (n.next().unwrap(), n.nth(1).unwrap())
    };
    s.load_chunk_now(Dim::Overworld, (x >> 4, z >> 4));
    let y: i32 = out.split(", ").nth(1).unwrap().parse().unwrap();
    assert_eq!(s.run_captured(&format!("execute if biome {x} {y} {z} taiga")).trim(), "Test passed");
}

#[test]
fn the_console_speaks_english() {
    for (key, english) in [
        ("advancements.story.root.title", "Minecraft"),
        ("multiplayer.player.joined", "%s joined the game"),
        ("multiplayer.player.left", "%s left the game"),
        ("disconnect.timeout", "Timed out"),
        ("multiplayer.disconnect.kicked", "Kicked by an operator"),
    ] {
        assert_eq!(gourd_protocol::Text::translate(key, ["%s".into()]).to_plain(), english);
    }
}

#[test]
fn structures_of_real_land() {
    let mut s = Server::start(gourd_server::Config { world_type: "normal".into(), ..test_config() }).unwrap();
    for what in ["#village", "stronghold"] {
        let out = s.run_captured(&format!("execute positioned 0 64 0 run locate structure {what}"));
        assert!(out.starts_with("The nearest ") && out.contains(", ~, "), "{out}");
    }
    let out = s.run_captured("execute positioned 0 64 0 run locate structure fortress");
    assert!(out.starts_with("Could not find a structure of type"), "{out}");
}
