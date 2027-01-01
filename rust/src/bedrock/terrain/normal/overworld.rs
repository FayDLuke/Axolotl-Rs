//! NormalTerrainStage, BiomeMapStage and surface passes for normal-v2.
use super::{
    aquifer::{Aquifer, Material},
    caves::{self, Field, Fields},
    climate::Climate,
    features,
    noise::{lerp, Normal},
    offset,
    random::Mt,
    structures,
    surface::block,
    Chunk, Coords, AIR, HEIGHT, MIN, SEA,
};
use crate::bedrock::{
    states,
    world::{BEDROCK, DIRT, GRASS_BLOCK},
};
use std::sync::LazyLock;

pub(super) static WATER: LazyLock<u16> = LazyLock::new(|| states::first("water").unwrap() as u16);
static LAVA: LazyLock<u16> = LazyLock::new(|| states::first("lava").unwrap() as u16);
pub(super) fn liquid(id: u16) -> bool {
    id == *WATER || id == *LAVA
}
pub(super) fn hash((x, z): Coords) -> u64 {
    ((x as u64) << 32) | u64::from(z as u32)
}
pub(super) fn java_hash(s: &str) -> u64 {
    s.encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c.into())) as u64
}
pub(super) struct Overworld {
    seed: u64,
    fields: Fields,
    surface: Normal,
    swamp: Normal,
    clay: Normal,
    mesa: Normal,
    iceberg: Normal,
    roof: Normal,
    bands: [u16; 192],
    pub(super) villages: Option<super::jigsaw::Villages>,
    heights: std::sync::Mutex<std::collections::HashMap<Coords, [i32; 256]>>,
    starts: std::sync::OnceLock<Vec<Coords>>,
}
fn clay_bands(seed: u64) -> [u16; 192] {
    let mut r = Mt::nukkit(seed ^ java_hash("clay_bands"));
    let mut bands = [block("hardened_clay"); 192];
    let mut i = 0;
    while i < 192 {
        i += r.inclusive(5) as usize + 1;
        if i < 192 {
            bands[i] = block("orange_terracotta");
        }
        i += 1;
    }
    for (base, color) in [
        (1, "yellow_terracotta"),
        (2, "brown_terracotta"),
        (1, "red_terracotta"),
    ] {
        for _ in 0..6 + r.inclusive(9) {
            let width = base + r.inclusive(3) as usize;
            let start = r.inclusive(191) as usize;
            bands[start..192.min(start + width)].fill(block(color));
        }
    }
    let mut start = 0;
    let mut bits = 0u32;
    for _ in 0..9 + r.inclusive(6) {
        if start >= 192 {
            break;
        }
        bands[start] = block("white_terracotta");
        for i in [start.wrapping_sub(1), start + 1] {
            if i == 0 || i >= 192 {
                continue;
            }
            if bits == 0 {
                bits = r.next() | 0x80000000;
            }
            if bits & 1 != 0 {
                bands[i] = block("light_gray_terracotta");
            }
            bits >>= 1;
        }
        start += r.inclusive(16) as usize + 4;
    }
    bands
}
impl Overworld {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            fields: Fields::new(seed),
            surface: Normal::seeded(seed, 6, &[1.; 3]),
            swamp: Normal::seeded(seed, 2, &[1.]),
            clay: Normal::seeded(seed, 8, &[1.]),
            mesa: Normal::seeded(seed, 2, &[1.; 3]),
            iceberg: Normal::seeded(seed, 6, &[1.; 4]),
            roof: Normal::seeded(seed, 3, &[1.]),
            bands: clay_bands(seed),
            villages: None,
            heights: Default::default(),
            starts: Default::default(),
        }
    }
    fn terrain(&self, climate: &Climate, key @ (cx, cz): Coords) -> Chunk {
        let (ox, oz) = (cx * 16, cz * 16);
        let mut grid = Vec::with_capacity(25);
        for i in 0..25 {
            let (x, z) = ((ox + i / 5 * 4) as f64, (oz + i % 5 * 4) as f64);
            let col = climate.column(x, z);
            let mut corners = [[0.; 8]; 49];
            for (k, c) in corners.iter_mut().enumerate() {
                let y = (MIN + k as i32 * 8) as f64;
                *c = self.fields.corner(x, y, z, climate.slope(&col, x, y, z));
            }
            grid.push(corners);
        }
        let mut chunk = Chunk {
            loot: Vec::new(),
            blocks: vec![AIR as u16; HEIGHT * 256],
            ground: [MIN; 256],
            biomes: std::array::from_fn(|i| {
                climate
                    .column((ox + (i >> 4) as i32).into(), (oz + (i & 15) as i32).into())
                    .biome
            }),
        };
        let mut water = Aquifer::new(self.seed, climate, &self.fields.water, key);
        let mut rng = Mt::nukkit(self.seed ^ hash(key));
        let stone = block("stone");
        let slate = block("deepslate");
        let veins = [
            ["copper_ore", "raw_copper_block", "granite"],
            ["deepslate_iron_ore", "raw_iron_block", "tuff"],
        ]
        .map(|row| row.map(block));
        let mix = |a: Field, b: Field, t: f64| std::array::from_fn(|i| lerp(a[i], b[i], t));
        // Match PNX's ascending cell order and descending local Y for the
        // random deepslate pass. Skip uniformly empty cells above sea level.
        for k in 0..48 {
            for a in 0..4 {
                for b in 0..4 {
                    let i = a * 5 + b;
                    if k >= 16
                        && [i, i + 1, i + 5, i + 6]
                            .iter()
                            .all(|&j| grid[j][k][0] <= 0. && grid[j][k + 1][0] <= 0.)
                    {
                        continue;
                    }
                    for x in a * 4..a * 4 + 4 {
                        for z in b * 4..b * 4 + 4 {
                            let (wx, wz) = (ox + x as i32, oz + z as i32);
                            let plane = |h: usize| {
                                let row =
                                    |j: usize| mix(grid[j][h], grid[j + 5][h], (x & 3) as f64 / 4.);
                                mix(row(i), row(i + 1), (z & 3) as f64 / 4.)
                            };
                            let (lo, hi) = (plane(k), plane(k + 1));
                            for j in (0..8).rev() {
                                let y = MIN + (k * 8 + j) as i32;
                                let field = mix(lo, hi, j as f64 / 8.);
                                let density = caves::density(&field);
                                let id = if density > 0. {
                                    self.fields
                                        .vein(wx, y, wz, &field)
                                        .map_or(stone, |(kind, material)| veins[kind][material])
                                } else {
                                    match water.resolve([wx, y, wz], density) {
                                        Material::Air => continue,
                                        Material::Water => *WATER,
                                        Material::Lava => *LAVA,
                                        Material::Stone => stone,
                                    }
                                };
                                let id = if id == stone
                                    && (y < 0 || (y <= 8 && rng.inclusive(9) as i32 >= y))
                                {
                                    slate
                                } else {
                                    id
                                };
                                chunk.blocks[offset(x, y, z)] = id;
                                let h = &mut chunk.ground[x * 16 + z];
                                *h = (*h).max(y);
                            }
                        }
                    }
                }
            }
        }
        for x in 0..16 {
            for z in 0..16 {
                for y in MIN..MIN + (rng.inclusive(6) as i32).max(1) {
                    if y == MIN || chunk.at(x, y, z) != AIR as u16 {
                        chunk.blocks[offset(x, y, z)] = BEDROCK as u16;
                    }
                }
                self.cover(&mut chunk, key, x, z);
            }
        }
        chunk
    }
    pub fn generate(&self, climate: &Climate, key: Coords) -> Chunk {
        let mut chunk = self.terrain(climate, key);
        features::ores(&mut chunk, self.seed, key);
        features::plants(&mut chunk, self.seed, key);
        structures::place(
            &mut chunk,
            self.seed,
            key,
            climate,
            &self.starts,
            self.villages.is_some(),
        );
        if let Some(v) = &self.villages {
            let ground = chunk.ground;
            structures::native_villages(&mut chunk, self.seed, key, climate, v, |(x, z)| {
                let k = (x >> 4, z >> 4);
                let i = ((x & 15) * 16 + (z & 15)) as usize;
                if k == key {
                    return ground[i];
                }
                // Base terrain only. Generating the full neighbour would recurse.
                let mut cache = self.heights.lock().unwrap();
                if cache.len() >= 128 && !cache.contains_key(&k) {
                    cache.clear();
                }
                cache
                    .entry(k)
                    .or_insert_with(|| self.terrain(climate, k).ground)[i]
            });
        }
        chunk
    }
    fn cover(&self, c: &mut Chunk, key: Coords, x: usize, z: usize) {
        let (wx, wz) = (
            (key.0 * 16 + x as i32) as f64,
            (key.1 * 16 + z as i32) as f64,
        );
        let i = x * 16 + z;
        let y = c.ground[i];
        let biome = c.biomes[i].surface;
        let at = |h| offset(x, h, z);
        let snow = matches!(biome,10..=13|26|30|31|46|47|140|158|182..=185);
        if y < MIN + 6 || c.at(x, y, z) == *LAVA {
            return;
        }
        let (top, mid) = match biome {
            2 | 16 | 17 | 26 | 40..=43 | 130 => (block("sand"), block("sand")),
            37..=39 | 165..=167 => (block("red_sand"), block("orange_terracotta")),
            25 | 182 | 189 => (block("stone"), block("stone")),
            14 | 15 => (block("mycelium"), DIRT as u16),
            32 | 33 | 160 | 161 => (block("podzol"), DIRT as u16),
            183 | 184 => (block("snow"), block("snow")),
            191 => (block("mud"), DIRT as u16),
            _ => (GRASS_BLOCK as u16, DIRT as u16),
        };
        if c.at(x, y, z) == *WATER {
            let mut h = y;
            while h > MIN + 3 && c.at(x, h, z) == *WATER {
                h -= 1;
            }
            if h > MIN + 3 {
                if y - h > 3 {
                    c.blocks[at(h)] = block(if matches!(biome, 2 | 16 | 40..=43) {
                        "sand"
                    } else {
                        "gravel"
                    });
                } else {
                    for b in h - 2..=h {
                        c.blocks[at(b)] = mid;
                    }
                }
            }
            if snow {
                c.blocks[at(y)] = block("ice");
            }
        } else {
            c.blocks[at(y)] = top;
            let layers = (2.5 + 1.5 * self.surface.sample(x as f64, 0., z as f64)).ceil() as i32;
            for h in 1..layers {
                c.blocks[at(y - h)] = mid;
            }
        }
        if matches!(biome, 6 | 191)
            && (y == SEA - 1 || (biome == 191 && y == SEA - 2))
            && self.swamp.sample(wx, y.into(), wz) > 0.
        {
            c.blocks[at(y)] = *WATER;
        }
        if matches!(biome, 37 | 38 | 165) {
            let shift = (self.clay.sample(wx, 0., wz) * 4. + 0.5).floor() as i32;
            let band = |h: i32| self.bands[(h + shift).rem_euclid(192) as usize];
            if y >= 74 {
                c.blocks[at(y)] = if y >= 256 {
                    block("orange_terracotta")
                } else {
                    band(y)
                };
            }
            for h in 64..=74 {
                if c.at(x, h, z) != AIR as u16 {
                    c.blocks[at(h)] = if (64..74).contains(&y) {
                        block("orange_terracotta")
                    } else {
                        band(h)
                    };
                }
            }
            let depth = 4 + (self.surface.sample(wx * 0.25, 0., wz * 0.25).abs() * 3.) as i32;
            for h in ((y - depth).max(MIN)..y).rev() {
                let id = c.at(x, h, z);
                if id == AIR as u16 || liquid(id) {
                    break;
                }
                c.blocks[at(h)] = band(h);
            }
            if biome == 38 && y > 97 {
                let v = self.surface.sample(wx * 0.25, y.into(), wz * 0.25).abs();
                c.blocks[at(y)] = if v <= 0.1818 || (0.5454..=0.909).contains(&v) {
                    block("coarse_dirt")
                } else {
                    GRASS_BLOCK as u16
                };
            }
            if biome == 165 {
                let pillar = (self.surface.sample(wx, 0., wz) * 8.25)
                    .abs()
                    .min(self.mesa.sample(wx * 0.2, 0., wz * 0.2) * 15.);
                if pillar > 0. {
                    let roof = (self.clay.sample(wx * 0.75, 0., wz * 0.75) * 75.)
                        .abs()
                        .ceil()
                        + 24.;
                    let h = 64 + (pillar * pillar * 2.5).min(roof) as i32;
                    for b in y + 1..=h {
                        c.blocks[at(b)] = band(b);
                    }
                    c.ground[i] = y.max(h);
                }
            }
        }
        if matches!(biome, 10 | 46 | 47) {
            let ice = (self.surface.sample(wx, 0., wz) * 8.25)
                .abs()
                .min(self.iceberg.sample(wx * 1.28, 0., wz * 1.28) * 15.);
            if ice > 1.8 {
                let roof = (self.roof.sample(wx * 1.17, 0., wz * 1.17) * 60.)
                    .abs()
                    .ceil()
                    + 14.;
                let size = (ice * ice * 1.2).min(roof);
                let mut r = Mt::nukkit(self.seed ^ hash(key) ^ wx as i64 as u64 ^ wz as i64 as u64);
                let mut snow = 3 + r.inclusive(4);
                let line = SEA + 18 + r.inclusive(10) as i32;
                for h in ((SEA - 7 - size as i32).max(1)..SEA + size as i32).rev() {
                    let id = c.at(x, h, z);
                    if (id == AIR as u16 && r.float() > 0.01) || (id == *WATER && r.float() > 0.15)
                    {
                        c.blocks[at(h)] = if snow > 0 && h > line {
                            snow -= 1;
                            block("snow")
                        } else {
                            block("packed_ice")
                        };
                        c.ground[i] = c.ground[i].max(h);
                    }
                }
            }
        }
    }
}
