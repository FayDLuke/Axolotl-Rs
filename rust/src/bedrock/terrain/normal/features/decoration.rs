//! CountGenerateFeature uses a separate Xoroshiro128 stream for each
//! identifier. PNX nextBoundedInt includes the upper endpoint.
use super::super::{overworld::WATER, SEA};
use super::{
    block, hash, java_hash, offset, states, Chunk, Coords, Random, AIR, DIRT, GRASS_BLOCK,
};

fn sides(x: usize, z: usize) -> impl Iterator<Item = (usize, usize)> {
    [
        (x.wrapping_sub(1), z),
        (x + 1, z),
        (x, z.wrapping_sub(1)),
        (x, z + 1),
    ]
    .into_iter()
    .filter(|&(x, z)| x < 16 && z < 16)
}

pub(super) fn scatter(c: &mut Chunk, seed: u64, key: Coords) {
    let seed = seed ^ hash(key);
    let stream = |name: &str| Random::new(seed ^ java_hash(name));
    let sand = [block("sand"), block("red_sand")];
    let dirt = [
        GRASS_BLOCK as u16,
        DIRT as u16,
        block("podzol"),
        block("mud"),
    ];
    let mut rng = Random::new(seed);
    if rng.bound(20) == 0 {
        let mut left = rng.bound(3);
        let reed = states::set(states::first("reeds").unwrap(), "age", 15).unwrap() as u16;
        for i in 0..256 {
            let (x, z) = (i >> 4, i & 15);
            if c.ground[i] != SEA {
                continue;
            }
            let ground = c.at(x, SEA, z);
            if (sand.contains(&ground) || dirt.contains(&ground))
                && sides(x, z).any(|(a, b)| c.at(a, SEA, b) == *WATER)
                && (1..4).all(|h| c.at(x, SEA + h, z) == AIR as u16)
            {
                for y in SEA + 1..=SEA + 3 {
                    c.blocks[offset(x, y, z)] = reed;
                }
                left -= 1;
                if left <= 0 {
                    break;
                }
            }
        }
    }
    let mut rng = stream("minecraft:fixup_waterlily_position_feature");
    for _ in 0..4 + rng.bound(3) {
        let (x, z) = (rng.bound(15) as usize, rng.bound(15) as usize);
        let i = x * 16 + z;
        if matches!(c.biomes[i].surface, 6 | 134 | 191)
            && c.ground[i] == SEA
            && c.at(x, SEA, z) == *WATER
            && c.at(x, SEA + 1, z) == AIR as u16
        {
            c.blocks[offset(x, SEA + 1, z)] = block("waterlily");
        }
    }
    let mut rng = stream("minecraft:desert_after_surface_cactus_feature_rules");
    rng.bound(1);
    for _ in 0..2 {
        let (x, z) = (1 + rng.bound(14) as usize, 1 + rng.bound(14) as usize);
        let i = x * 16 + z;
        let y = c.ground[i] + 1;
        let height = match rng.bound(19) {
            16.. => 3,
            11.. => 2,
            _ => 1,
        };
        if !matches!(c.biomes[i].surface,2|17|37..=39|130|165..=167)
            || y <= 0
            || y + height >= 319
            || !sand.contains(&c.at(x, y - 1, z))
            || !sides(x, z).all(|(a, b)| c.at(a, y, b) == AIR as u16)
            || !(y..=y + height + 1).all(|h| c.at(x, h, z) == AIR as u16)
        {
            continue;
        }
        for h in y..=y + height {
            c.blocks[offset(x, h, z)] = block("cactus");
        }
        if rng.next() & 1 != 0 {
            c.blocks[offset(x, y + height + 1, z)] = block("cactus_flower");
        }
    }
    for (name, base, extra, plant) in [
        (
            "minecraft:scatter_sweet_berry_bush_feature",
            -66,
            70,
            "sweet_berry_bush",
        ),
        ("minecraft:pumpkin_feature", -2000, 2015, "pumpkin"),
        (
            "minecraft:jungle_after_surface_melon_feature",
            -1500,
            1520,
            "melon_block",
        ),
        ("minecraft:dead_bush_feature", -10, 12, "deadbush"),
        (
            "minecraft:scatter_swamp_flower_feature",
            -10,
            12,
            "blue_orchid",
        ),
        ("minecraft:bamboo_then_podzol_feature", 240, 80, "bamboo"),
    ] {
        if plant == "bamboo" && !c.biomes.iter().any(|b| matches!(b.surface, 48 | 49)) {
            continue;
        }
        let mut rng = stream(name);
        for _ in 0..base + rng.bound(extra + 1) {
            let (x, z) = (rng.bound(16) as usize, rng.bound(16) as usize);
            let i = x * 16 + z;
            let y = c.ground[i] + 1;
            if !(SEA..320).contains(&y) || c.at(x, y, z) != AIR as u16 {
                continue;
            }
            let biome = c.biomes[i].surface;
            let ground = c.at(x, y - 1, z);
            let supported = match plant {
                "deadbush" => sand.contains(&ground) && matches!(biome,2|17|37..=39|130|165..=167),
                "bamboo" => dirt.contains(&ground) && matches!(biome, 48 | 49),
                "sweet_berry_bush" => {
                    dirt.contains(&ground)
                        && matches!(biome, 5 | 19 | 30..=33 | 133 | 158 | 160 | 161)
                }
                "melon_block" => {
                    dirt.contains(&ground) && matches!(biome, 21..=23 | 48 | 49 | 149 | 151)
                }
                "blue_orchid" => ground == GRASS_BLOCK as u16 && matches!(biome, 6 | 134),
                _ => ground == GRASS_BLOCK as u16,
            };
            if !supported {
                continue;
            }
            if plant == "bamboo" {
                let height = 5 + rng.bound(11);
                if y + height < 320 && (y..=y + height).all(|h| c.at(x, h, z) == AIR as u16) {
                    c.blocks[offset(x, y - 1, z)] = block("podzol");
                    let stem = block(plant);
                    for h in y..=y + height {
                        c.blocks[offset(x, h, z)] = stem;
                    }
                }
            } else {
                c.blocks[offset(x, y, z)] = if plant == "sweet_berry_bush" {
                    states::set(states::first(plant).unwrap(), "growth", 7).unwrap() as u16
                } else {
                    block(plant)
                };
            }
        }
    }
    let mut rng = stream("minecraft:scatter_plains_flower_feature");
    if rng.bound(9) == 8 {
        let (x, z) = (rng.bound(15), rng.bound(15));
        let radius = 2 + rng.bound(2);
        for a in (x - radius).max(0)..=(x + radius).min(15) {
            for b in (z - radius).max(0)..=(z + radius).min(15) {
                if (a - x).pow(2) + (b - z).pow(2) > radius * radius || rng.float() >= 0.1 {
                    continue;
                }
                let (a, b) = (a as usize, b as usize);
                let i = a * 16 + b;
                let y = c.ground[i];
                if y < 319
                    && matches!(c.biomes[i].surface, 1 | 129 | 186)
                    && c.at(a, y, b) == GRASS_BLOCK as u16
                    && c.at(a, y + 1, b) == AIR as u16
                {
                    let name = [
                        "azure_bluet",
                        "cornflower",
                        "dandelion",
                        "oxeye_daisy",
                        "poppy",
                        "orange_tulip",
                        "pink_tulip",
                        "red_tulip",
                        "white_tulip",
                    ][rng.bound(9) as usize];
                    c.blocks[offset(a, y + 1, b)] = block(name);
                }
            }
        }
    }
}

#[test]
fn shoreline_and_desert_features_respect_support() {
    use super::super::Generator;
    let mut chunk = Generator::new(1).generate((0, 0));
    chunk.blocks.resize(384 * 256, AIR as u16);
    chunk.blocks.fill(AIR as u16);
    chunk.ground.fill(SEA);
    for i in 0..256 {
        chunk.biomes[i].surface = 2;
        chunk.blocks[offset(i >> 4, SEA, i & 15)] = block("sand");
    }
    scatter(&mut chunk, 42, (0, 0));
    assert!(chunk.blocks.contains(&block("cactus")));
    for i in 0..256 {
        chunk.biomes[i].surface = 6;
        chunk.blocks[offset(i >> 4, SEA, i & 15)] = *WATER;
    }
    chunk.blocks[offset(0, SEA, 0)] = GRASS_BLOCK as u16;
    let seed = (0..1000).find(|&s| Random::new(s).bound(20) == 0).unwrap();
    scatter(&mut chunk, seed, (0, 0));
    assert!(chunk.blocks.contains(&block("waterlily")));
    for y in SEA + 1..=SEA + 3 {
        assert_eq!(states::name(chunk.at(0, y, 0).into()), Some("reeds"));
    }
    for id in [
        "bamboo",
        "cactus_flower",
        "pumpkin",
        "melon_block",
        "deadbush",
        "blue_orchid",
        "azure_bluet",
        "cornflower",
        "dandelion",
        "oxeye_daisy",
        "poppy",
        "orange_tulip",
        "pink_tulip",
        "red_tulip",
        "white_tulip",
    ] {
        assert_ne!(block(id), AIR as u16);
    }
}
