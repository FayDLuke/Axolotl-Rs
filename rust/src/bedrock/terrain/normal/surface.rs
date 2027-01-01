//! Reduced single-chunk surface and population passes. No neighbour loads.
use super::{offset, Chunk, Field, Random, AIR, MIN, SEA};
use crate::bedrock::{
    inventory::Item,
    states,
    world::{BEDROCK, DIRT, GRASS_BLOCK},
};
use std::sync::LazyLock;

pub(super) fn block(name: &str) -> u16 {
    let id = Item::by_name(name)
        .map(|item| item.block)
        .filter(|&id| id != 0)
        .or_else(|| states::first(name).map(|v| v as u32))
        .unwrap_or_else(|| panic!("unmapped terrain block {name}"));
    u16::try_from(id).unwrap()
}
struct Ore {
    id: [u16; 2],
    min: i32,
    max: i32,
    attempts: usize,
    size: usize,
}
struct Palette {
    stone: u16,
    slate: u16,
    water: u16,
    ice: u16,
    sand: u16,
    sandstone: u16,
    red_sand: u16,
    clay: u16,
    gravel: u16,
    snow: u16,
    mycelium: u16,
    trees: [[u16; 2]; 6],
    ores: Vec<Ore>,
}
static PALETTE: LazyLock<Palette> = LazyLock::new(|| Palette {
    stone: block("stone"),
    slate: block("deepslate"),
    water: states::first("water").unwrap() as u16,
    ice: block("ice"),
    sand: block("sand"),
    sandstone: block("sandstone"),
    red_sand: block("red_sand"),
    clay: block("hardened_clay"),
    gravel: block("gravel"),
    snow: block("snow"),
    mycelium: block("mycelium"),
    trees: ["oak", "birch", "spruce", "jungle", "acacia", "cherry"].map(|wood| {
        [
            block(&format!("{wood}_log")),
            block(&format!("{wood}_leaves")),
        ]
    }),
    ores: [
        ("coal", 0, 160, 28, 16),
        ("iron", -60, 80, 24, 10),
        ("copper", -16, 112, 16, 12),
        ("gold", -64, 32, 6, 9),
        ("redstone", -64, 16, 10, 8),
        ("lapis", -64, 64, 5, 7),
        ("diamond", -64, 16, 7, 5),
    ]
    .into_iter()
    .map(|(name, min, max, attempts, size)| Ore {
        id: [
            block(&format!("{name}_ore")),
            block(&format!("deepslate_{name}_ore")),
        ],
        min,
        max,
        attempts,
        size,
    })
    .collect(),
});
impl Chunk {
    pub(super) fn surface(&mut self, x: usize, z: usize, values: &[Field], r: &mut Random) {
        let p = &*PALETTE;
        let i = x * 16 + z;
        let biome = self.biomes[i].surface;
        let frozen = matches!(biome,10..=13|26|30|31|46|47|140|158|182..=185);
        let top = MIN + values.iter().rposition(|f| f[0] > 0.).unwrap_or(0) as i32;
        self.ground[i] = top;
        let (cover, filler) = match biome {
            2 | 16 | 17 | 26 | 40..=43 | 130 => (p.sand, p.sand),
            37..=39 | 165..=167 => (p.red_sand, p.clay),
            25 | 182 | 189 => (p.stone, p.stone),
            _ if top < SEA - 1 => (p.gravel, p.gravel),
            _ if frozen => (p.snow, DIRT as u16),
            14 | 15 => (p.mycelium, DIRT as u16),
            _ => (GRASS_BLOCK as u16, DIRT as u16),
        };
        let soil = 2 + (r.next() % 3) as i32;
        for y in MIN..=top.max(SEA - 1) {
            let [solid, a, b, cheese] = values[(y - MIN) as usize];
            let depth = top - y;
            let id = if y < MIN + 5 && y - MIN <= (r.next() % 5) as i32 {
                BEDROCK as u16
            } else if y > top && y < SEA {
                if frozen && y == SEA - 1 {
                    p.ice
                } else {
                    p.water
                }
            } else if solid <= 0.
                || (depth > 6 && y > MIN + 5 && (a.abs().max(b.abs()) < 0.072 || cheese < -0.59))
            {
                AIR as u16
            } else if depth == 0 {
                cover
            } else if depth <= soil {
                filler
            } else if filler == p.sand && depth <= soil + 3 {
                p.sandstone
            } else if y <= 0 || (y <= 8 && y <= (r.next() % 9) as i32) {
                p.slate
            } else {
                p.stone
            };
            self.blocks[offset(x, y, z)] = id;
        }
    }
    pub(super) fn populate(&mut self, r: &mut Random) {
        let p = &*PALETTE;
        for ore in &p.ores {
            for _ in 0..ore.attempts {
                let mut x = (r.next() % 16) as i32;
                let mut z = (r.next() % 16) as i32;
                let mut y = ore.min + (r.next() % (ore.max - ore.min) as u64) as i32;
                for _ in 0..ore.size {
                    if !(0..16).contains(&x)
                        || !(0..16).contains(&z)
                        || !(ore.min..ore.max).contains(&y)
                    {
                        break;
                    }
                    let id = &mut self.blocks[offset(x as usize, y, z as usize)];
                    if *id == p.stone || *id == p.slate {
                        *id = ore.id[usize::from(*id == p.slate)];
                    }
                    match r.next() % 6 {
                        0 => x += 1,
                        1 => x -= 1,
                        2 => z += 1,
                        3 => z -= 1,
                        4 => y += 1,
                        _ => y -= 1,
                    }
                }
            }
        }
        for _ in 0..10 {
            let x = 2 + (r.next() % 12) as usize;
            let z = 2 + (r.next() % 12) as usize;
            let i = x * 16 + z;
            let y = self.ground[i];
            if !(SEA - 1..309).contains(&y)
                || ![GRASS_BLOCK as u16, p.snow].contains(&self.at(x, y, z))
            {
                continue;
            }
            let (kind, chance) = match self.biomes[i].surface {
                4 | 18 | 29 | 132 | 157 | 193 | 195 => (usize::from(r.next() % 5 == 0), 80),
                27 | 28 | 155 | 156 => (1, 75),
                5 | 19 | 30..=33 | 133 | 158 | 160 | 161 | 185 => (2, 65),
                21..=23 | 48 | 49 | 149 | 151 => (3, 85),
                35 | 36 | 163 | 164 => (4, 12),
                192 => (5, 65),
                1 | 129 | 186 => (0, 2),
                _ => continue,
            };
            if r.next() % 100 >= chance {
                continue;
            }
            let [log, leaves] = p.trees[kind];
            let crown = y + 4 + (r.next() % 3) as i32;
            if !(y + 1..=crown + 1).all(|h| self.at(x, h, z) == AIR as u16) {
                continue;
            }
            self.blocks[offset(x, y, z)] = DIRT as u16;
            for h in y + 1..=crown {
                self.blocks[offset(x, h, z)] = log;
            }
            for h in crown - 2..=crown + 1 {
                let radius = if h < crown { 2 } else { 1 };
                for a in x - radius..=x + radius {
                    for b in z - radius..=z + radius {
                        if a.abs_diff(x) + b.abs_diff(z) == 2 * radius
                            && (h > crown || r.next() & 1 == 0)
                        {
                            continue;
                        }
                        let leaf = &mut self.blocks[offset(a, h, b)];
                        if *leaf == AIR as u16 {
                            *leaf = leaves;
                        }
                    }
                }
            }
        }
    }
}
