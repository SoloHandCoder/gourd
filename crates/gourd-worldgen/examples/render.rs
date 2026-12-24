//! Draws a top-down map, or a vertical cut with `cut`, as a PPM image.
//! usage: render <seed> <overworld|the_nether|the_end> <chunk x> <chunk z> <chunks> <out.ppm> [cut|cut block z]
use gourd_data::{block_of, state};
use gourd_world::{Chunk, Dim, Generator};
use std::collections::HashMap;

fn colour(s: u16) -> [u8; 3] {
    let n = block_of(s).name;
    let table: &[(&str, [u8; 3])] = &[
        ("water", [50, 80, 200]),
        ("kelp", [50, 100, 150]),
        ("seagrass", [50, 110, 160]),
        ("lava", [240, 110, 20]),
        ("grass_block", [100, 160, 60]),
        ("short_grass", [90, 150, 50]),
        ("fern", [80, 140, 60]),
        ("cherry_leaves", [240, 170, 200]),
        ("spruce_leaves", [50, 90, 60]),
        ("dark_oak_leaves", [40, 90, 20]),
        ("leaves", [50, 120, 30]),
        ("snow", [245, 250, 255]),
        ("ice", [150, 180, 250]),
        ("red_sand", [190, 100, 40]),
        ("sand", [220, 210, 160]),
        ("deepslate", [70, 70, 75]),
        ("tuff", [100, 105, 95]),
        ("gravel", [130, 125, 125]),
        ("podzol", [110, 75, 40]),
        ("mycelium", [120, 105, 115]),
        ("dirt", [135, 95, 65]),
        ("mud", [60, 55, 60]),
        ("moss", [90, 110, 40]),
        ("log", [100, 75, 45]),
        ("cactus", [30, 110, 30]),
        ("terracotta", [160, 95, 65]),
        ("netherrack", [110, 45, 45]),
        ("crimson", [150, 20, 30]),
        ("warped", [20, 130, 120]),
        ("nether_wart", [130, 0, 0]),
        ("soul", [80, 60, 50]),
        ("basalt", [75, 75, 80]),
        ("blackstone", [45, 35, 45]),
        ("glowstone", [250, 210, 120]),
        ("end_stone", [220, 225, 160]),
        ("obsidian", [25, 15, 40]),
        ("chorus", [140, 100, 140]),
        ("bedrock", [40, 40, 40]),
        ("ore", [250, 60, 250]),
        ("granite", [150, 105, 85]),
        ("diorite", [190, 190, 190]),
        ("andesite", [135, 135, 135]),
        ("calcite", [225, 225, 220]),
    ];
    table.iter().find(|(k, _)| n.contains(k)).map_or(if s == 0 { [160, 200, 250] } else { [125, 125, 125] }, |e| e.1)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let [seed, dim, cx, cz, n, out] = &a[1..7] else { panic!("see the top of this file") };
    let g = gourd_worldgen::NormalGenerator::new(gourd_worldgen::parse_seed(seed).unwrap_or(0));
    let dim = Dim::from_name(dim).expect("dimension");
    let (cx, cz, n): (i32, i32, i32) = (cx.parse().unwrap(), cz.parse().unwrap(), n.parse().unwrap());
    let cut: Option<i32> = a.get(7).map(|_| a.get(8).map_or(8, |z| z.parse().unwrap()));
    let rows = if cut.is_some() { 1 } else { n };
    let start = std::time::Instant::now();
    let chunks: HashMap<(i32, i32), Chunk> = (0..n * rows).map(|i| (cx + i % n, cz + i / n)).map(|p| (p, g.generate(dim, p))).collect();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    // tells whether a change that was only to make it faster changed the terrain
    let mut all: Vec<_> = chunks.iter().collect();
    all.sort_unstable_by_key(|c| c.0);
    let cells = all.iter().flat_map(|(_, c)| &c.sections).flat_map(|s| s.states.iter().chain(s.biomes.iter()));
    let hash = cells.fold(0xcbf29ce484222325u64, |h, v| (h ^ v as u64).wrapping_mul(0x100000001b3));
    println!("{:.1} ms per chunk, hash {hash:016x}", ms / chunks.len() as f64);
    let mut img = vec![];
    let width = n * 16;
    let height = if cut.is_some() { dim.height() } else { width };
    let chunk = |x: i32, z: i32| &chunks[&(x >> 4, z >> 4)];
    // the nether is drawn from below its ceiling
    let top = |x: i32, z: i32| {
        let c = chunk(x, z);
        let mut y = if dim == Dim::Nether { 100 } else { dim.min_y() + dim.height() };
        if dim == Dim::Nether {
            while y > 0 && c.get(x, y - 1, z) != 0 {
                y -= 1;
            }
        }
        while y > dim.min_y() && c.get(x, y - 1, z) == 0 {
            y -= 1;
        }
        y - 1
    };
    for v in 0..height {
        for u in 0..width {
            let x = cx * 16 + u;
            if let Some(z) = cut {
                img.extend(colour(chunk(x, cz * 16 + z).get(x, dim.min_y() + dim.height() - 1 - v, cz * 16 + z)));
                continue;
            }
            let z = cz * 16 + v;
            let y = top(x, z);
            let mut c = if y < dim.min_y() { [10, 5, 15] } else { colour(chunk(x, z).get(x, y, z)) }.map(|c| c as f32);
            let north = if v > 0 { top(x, z - 1) } else { y };
            let mut light = if y > north {
                1.15
            } else if y < north {
                0.85
            } else {
                1.0
            };
            if chunk(x, z).get(x, y, z) == state::WATER {
                let depth = (1..40).take_while(|d| chunk(x, z).get(x, y - d, z) == state::WATER).count();
                light = 1.1 - depth as f32 * 0.015;
            }
            c.iter_mut().for_each(|c| *c = (*c * light).min(255.0));
            img.extend(c.map(|c| c as u8));
        }
    }
    let mut file = format!("P6 {width} {height} 255\n").into_bytes();
    file.extend(img);
    std::fs::write(out, file).unwrap();
}
