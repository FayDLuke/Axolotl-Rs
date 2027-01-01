//! OreGeneratorFeature and classic tree placement adapted to immutable chunks.
mod decoration;
use super::{
    noise::Random,
    offset,
    overworld::{hash, java_hash},
    surface::block,
    Chunk, Coords, AIR, MIN,
};
use crate::bedrock::{
    states,
    world::{DIRT, GRASS_BLOCK},
};
use std::sync::LazyLock;

impl Random {
    pub(super) fn bound(&mut self, n: i32) -> i32 {
        (self.next() as i32 & i32::MAX) % n
    }
    fn float(&mut self) -> f32 {
        (self.next() >> 40) as f32 / 16777216.
    }
    fn double(&mut self) -> f64 {
        (self.next() >> 11) as f64 / 9007199254740992.
    }
}
#[derive(serde::Deserialize)]
struct Rule {
    name: String,
    states: [String; 2],
    stone_only: bool,
    count: i32,
    size: i32,
    low: i32,
    high: i32,
    triangle: bool,
    rare: bool,
    skip_air: f32,
}
static ORES: LazyLock<Vec<(Rule, [u16; 2])>> = LazyLock::new(|| {
    let rules: Vec<Rule> =
        serde_json::from_str(include_str!("../../../../protocol/2259/pnx_ores.json")).unwrap();
    rules
        .into_iter()
        .map(|r| {
            let ids = r.states.each_ref().map(|s| block(s));
            (r, ids)
        })
        .collect()
});
impl Rule {
    fn enabled(&self, c: &Chunk) -> bool {
        let test = |biome: u8| match biome {
            37..=39 | 165..=167 => self.name.starts_with("minecraft:mesa_"),
            3 | 20 | 34 | 131 | 162 | 182..=185 | 189 => {
                self.name.contains("mountains_")
                    || self.name.contains("emerald")
                    || self.name.contains("silverfish")
            }
            _ => false,
        };
        if self.name.contains("dripstone") {
            return c.biomes.iter().any(|b| b.at(30) == 188);
        }
        if self.name.contains("emerald") || !self.name.starts_with("minecraft:overworld_") {
            return c.biomes.iter().any(|b| test(b.surface));
        }
        true
    }
    fn cluster(
        &self,
        r: &mut Random,
        [x, y, z]: [i32; 3],
        mut emit: impl FnMut(usize, i32, usize),
    ) {
        let theta = r.float() * std::f32::consts::PI;
        let (sin, cos) = theta.sin_cos();
        let size = self.size as f64;
        let h = y + r.bound(4) - 2;
        let dh = y + r.bound(4) - 2 - h;
        for step in 0..self.size {
            let t = step as f64 / size;
            let s = size * (1. - 2. * t) / 8.;
            let (cx, cy, cz) = (
                (x + 8) as f64 + s * sin as f64,
                h as f64 + t * dh as f64,
                (z + 8) as f64 + s * cos as f64,
            );
            let rad = 0.5 + (1. + (t * std::f64::consts::PI).sin()) * r.double() * size / 32.;
            let range = |center: f64, min: i32, max: i32| {
                ((center - rad).floor() as i32).max(min)..=((center + rad).floor() as i32).min(max)
            };
            for a in range(cx, 0, 15) {
                let dx = (a as f64 + 0.5 - cx).powi(2);
                for b in range(cy, MIN, 319) {
                    let dxy = dx + (b as f64 + 0.5 - cy).powi(2);
                    if dxy >= rad * rad {
                        continue;
                    }
                    for d in range(cz, 0, 15) {
                        if dxy + (d as f64 + 0.5 - cz).powi(2) < rad * rad {
                            emit(a as usize, b, d as usize);
                        }
                    }
                }
            }
        }
    }
}
pub(super) fn ores(c: &mut Chunk, seed: u64, key: Coords) {
    let stone = block("stone");
    let slate = block("deepslate");
    let max = *c.ground.iter().max().unwrap();
    let mut ore = Vec::new();
    for (rule, ids) in ORES.iter() {
        if rule.low > max + 5 || !rule.enabled(c) {
            continue;
        }
        // PNX centres clusters at start + 8. Replay the four origin chunks
        // against this chunk instead of mutating live neighbours.
        for dx in -1..=0 {
            for dz in -1..=0 {
                let source = (key.0 + dx, key.1 + dz);
                let salt = hash(source);
                let mut r = Random::new(salt ^ seed.wrapping_add(java_hash(&rule.name)));
                if rule.rare && r.bound(rule.count) != 0 {
                    continue;
                }
                for _ in 0..if rule.rare { 1 } else { rule.count } {
                    let x = dx * 16 + r.bound(15);
                    let z = dz * 16 + r.bound(15);
                    let span = rule.high.min(320) - rule.low;
                    let y = rule.low
                        + if rule.triangle {
                            r.bound(span - span / 2 + 1) + r.bound(span / 2 + 1)
                        } else {
                            r.bound(span + 2)
                        };
                    if y > max + 5 {
                        continue;
                    }
                    let mut cluster =
                        Random::new(seed ^ salt ^ ((key.0 * 16 + x + y + key.1 * 16 + z) as u64));
                    let mut exposed = false;
                    ore.clear();
                    rule.cluster(&mut cluster, [x, y, z], |a, b, d| {
                        let i = offset(a, b, d);
                        let id = c.blocks[i];
                        if id != stone && (rule.stone_only || id != slate) {
                            return;
                        }
                        if rule.skip_air != 0. && b > MIN && b < 319 {
                            exposed |=
                                c.at(a, b + 1, d) == AIR as u16 || c.at(a, b - 1, d) == AIR as u16;
                        }
                        ore.push((i, ids[usize::from(id == slate)]));
                    });
                    if !exposed || cluster.float() >= rule.skip_air {
                        for &(i, id) in &ore {
                            c.blocks[i] = id;
                        }
                    }
                }
            }
        }
    }
}
static WOOD: LazyLock<[[u16; 2]; 9]> = LazyLock::new(|| {
    [
        "oak", "birch", "spruce", "jungle", "acacia", "cherry", "dark_oak", "mangrove", "pale_oak",
    ]
    .map(|s| [block(&format!("{s}_log")), block(&format!("{s}_leaves"))])
});

fn tree(c: &mut Chunk, r: &mut Random, x: usize, z: usize, kind: usize) {
    let [log, leaves] = WOOD[kind];
    let y = c.ground[x * 16 + z] + 1;
    let height = match kind {
        1 => 5 + r.bound(4),
        2 => 6 + r.bound(4),
        3 => 7 + r.bound(8),
        _ => 4 + r.bound(4),
    };
    if y + height >= 316 || !(y..=y + height).all(|h| c.at(x, h, z) == AIR as u16) {
        return;
    }
    c.blocks[offset(x, y - 1, z)] = DIRT as u16;
    for h in y..y + height {
        c.blocks[offset(x, h, z)] = log;
    }
    let mut layer = |h: i32, radius: usize, spruce: bool, r: &mut Random| {
        for a in x - radius..=x + radius {
            for b in z - radius..=z + radius {
                if radius > 0
                    && a.abs_diff(x) == radius
                    && b.abs_diff(z) == radius
                    && (spruce || h == y + height || r.bound(2) == 0)
                {
                    continue;
                }
                let spot = &mut c.blocks[offset(a, h, b)];
                if *spot == AIR as u16 {
                    *spot = leaves;
                }
            }
        }
    };
    if kind == 2 {
        let bottom = y + 1 + r.bound(2);
        let top = y + height + r.bound(3);
        let max = 2 + r.bound(2) as usize;
        let (mut radius, mut ceiling, mut reset) = (r.bound(2) as usize, 1, 0);
        for h in (bottom..=top).rev() {
            layer(h, radius, true, r);
            if radius >= ceiling {
                radius = reset;
                reset = 1;
                ceiling = max.min(ceiling + 1);
            } else {
                radius += 1;
            }
        }
    } else {
        for dy in -3..=0 {
            layer(y + height + dy, if dy <= -2 { 2 } else { 1 }, false, r);
        }
    }
}
pub(super) fn plants(c: &mut Chunk, seed: u64, key: Coords) {
    let mut r = Random::new(seed ^ hash(key) ^ java_hash("minecraft:surface_trees_feature"));
    let soils = [GRASS_BLOCK as u16, block("podzol"), block("mud")];
    for _ in 0..12 {
        let (x, z) = (3 + r.bound(10) as usize, 3 + r.bound(10) as usize);
        let i = x * 16 + z;
        if !soils.contains(&c.at(x, c.ground[i], z)) {
            continue;
        }
        let (kind, chance) = match c.biomes[i].surface {
            4 | 18 | 132 | 195 => (usize::from(r.bound(5) == 0), 10),
            27 | 28 | 155 | 156 => (1, 10),
            5 | 19 | 30..=33 | 133 | 158 | 160 | 161 | 185 => (2, 9),
            21..=23 | 48 | 49 | 149 | 151 => (3, 12),
            35 | 36 | 163 | 164 => (4, 2),
            192 => (5, 9),
            29 | 157 => (6, 12),
            191 => (7, 10),
            193 => (8, 12),
            1 | 129 | 186 if r.bound(8) == 0 => (0, 1),
            6 | 34 => (0, 3),
            _ => continue,
        };
        if r.bound(12) < chance {
            tree(c, &mut r, x, z, kind);
        }
    }
    decoration::scatter(c, seed, key);
    let grass = block("short_grass");
    let flower = [block("dandelion"), block("poppy")];
    let snow = states::first("snow_layer").unwrap() as u16;
    let moss = block("moss_block");

    let stone = block("stone");
    let slate = block("deepslate");
    for x in 0..16 {
        for z in 0..16 {
            let i = x * 16 + z;
            let y = c.ground[i];
            let biome = c.biomes[i];
            if biome.at(40) == 187 {
                for h in (y - 126).max(MIN + 1)..=(y - 26) {
                    if c.at(x, h + 1, z) == AIR as u16 && [stone, slate].contains(&c.at(x, h, z)) {
                        c.blocks[offset(x, h, z)] = moss;
                        if r.bound(3) == 0 {
                            c.blocks[offset(x, h + 1, z)] = block("moss_carpet");
                        }
                    }
                }
            }
            if y >= 316 || c.at(x, y + 1, z) != AIR as u16 {
                continue;
            }
            let floor = c.at(x, y, z);
            if matches!(biome.surface,10..=13|26|30|31|46|47|140|158|182..=185)
                && !super::overworld::liquid(floor)
            {
                c.blocks[offset(x, y + 1, z)] = snow;
            } else if floor == GRASS_BLOCK as u16 && r.bound(5) == 0 {
                let flower_chance = if matches!(biome.surface, 132 | 186) {
                    2
                } else {
                    12
                };
                c.blocks[offset(x, y + 1, z)] = if r.bound(flower_chance) == 0 {
                    flower[r.bound(2) as usize]
                } else {
                    grass
                };
            }
        }
    }
}
