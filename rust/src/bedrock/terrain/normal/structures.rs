//! NormalPopulatorStage. Determine every potential origin that overlaps a
//! chunk from world coordinates. Never load a neighbour or write to its save.
//! Placement follows PNX. Building plans in pieces.rs are local Rust designs.
mod pieces;
use super::{climate::Climate, noise::Random, overworld::hash, random::Mt, Chunk, Coords};
use pieces::Site;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Village,
    Scattered,
    Treasure,
    OceanRuin,
    Ship,
    Portal,
    Monument,
    Tower,
    Trail,
    Trial,
    City,
    Mansion,
}
use Kind::*;
#[derive(Clone, Copy)]
struct Spread(Kind, u32, i32, i32, bool, i32);
const VILLAGE: Spread = Spread(Village, 10387312, 34, 8, true, 2);
const SPREADS: [Spread; 12] = [
    Spread(Scattered, 14357617, 32, 8, false, 1),
    Spread(Treasure, 16842397, 4, 2, true, 0),
    Spread(OceanRuin, 14357621, 20, 8, false, 1),
    Spread(Ship, 165745295, 24, 4, false, 1),
    Spread(Portal, 40552231, 40, 15, false, 1),
    Spread(Monument, 10387313, 32, 5, true, 2),
    Spread(Tower, 165745296, 80, 24, true, 1),
    Spread(Trail, 83469867, 34, 8, false, 1),
    Spread(Trial, 94251327, 34, 12, false, 2),
    Spread(City, 0x01327220, 24, 8, true, 2),
    Spread(Mansion, 10387319, 80, 20, true, 2),
    VILLAGE,
];
fn village(b: u8) -> bool {
    matches!(b, 1 | 2 | 5 | 12 | 30 | 35 | 129 | 186)
}
fn ocean(b: u8) -> bool {
    matches!(b, 0 | 10 | 24 | 40..=47)
}
fn biome(c: &Climate, (x, z): Coords, delta: i32) -> u8 {
    c.column((x * 16 + delta).into(), (z * 16 + delta).into())
        .biome
        .surface
}
impl Spread {
    fn candidate(self, seed: u64, x: i32, z: i32) -> Coords {
        self.draw(seed, x, z).0
    }
    fn draw(self, seed: u64, x: i32, z: i32) -> (Coords, Mt) {
        let Self(_, salt, spacing, min, tri, _) = self;
        let s = (x as u32)
            .wrapping_mul(0x9939f508)
            .wrapping_add((z as u32).wrapping_mul(0xf1565bd5))
            .wrapping_add(seed as u32)
            .wrapping_add(salt);
        let mut r = Mt::bedrock(s);
        let mut sample = || (r.next() % (spacing - min) as u32) as i32;
        let mut offset = || {
            if tri {
                (sample() + sample()) / 2
            } else {
                sample()
            }
        };
        ((x * spacing + offset(), z * spacing + offset()), r)
    }
    fn nearby(self, seed: u64, (x, z): Coords, mut apply: impl FnMut(Coords)) {
        let Self(_, _, spacing, _, _, margin) = self;
        let range = |c: i32| (c - margin).div_euclid(spacing)..=(c + margin).div_euclid(spacing);
        for a in range(x) {
            for b in range(z) {
                let p = self.candidate(seed, a, b);
                if (p.0 - x).abs() <= margin && (p.1 - z).abs() <= margin {
                    apply(p)
                }
            }
        }
    }
}
fn fits(k: Kind, b: u8) -> bool {
    match k {
        Village => village(b),
        Tower => village(b) || matches!(b, 184 | 185 | 192),
        Scattered => matches!(
            b,
            2 | 17 | 130 | 6 | 191 | 12 | 30 | 184 | 21..=23 | 48 | 49 | 149 | 151
        ),
        Treasure => matches!(b, 15 | 16 | 25 | 26),
        OceanRuin => ocean(b),
        Ship => ocean(b) || matches!(b, 16 | 26),
        Monument => matches!(b, 24 | 41 | 43 | 45 | 47),
        Trail => matches!(b, 5 | 21 | 30 | 32 | 33 | 48 | 160 | 161),
        Mansion => matches!(b, 29 | 157),
        Portal | Trial | City => true,
    }
}
fn initial_strongholds(seed: u64, c: &Climate) -> Vec<Coords> {
    let mut rng = Mt::bedrock(seed as u32);
    let mut angle = rng.float() * std::f32::consts::TAU;
    let mut radius = 40 + (rng.next() % 16) as i32;
    let mut sites = Vec::new();
    for _ in 0..1000 {
        let x = (radius as f32 * angle.cos()).floor() as i32;
        let z = (radius as f32 * angle.sin()).floor() as i32;
        let mut found = None;
        for a in (x - 8).div_euclid(34)..=(x + 7).div_euclid(34) {
            for b in (z - 8).div_euclid(34)..=(z + 7).div_euclid(34) {
                let p = VILLAGE.candidate(seed, a, b);
                if (x - 8..x + 8).contains(&p.0)
                    && (z - 8..z + 8).contains(&p.1)
                    && village(biome(c, p, 8))
                    && found.is_none_or(|prior| p < prior)
                {
                    found = Some(p);
                }
            }
        }
        if let Some(p) = found {
            sites.push(p);
            if sites.len() == 3 {
                break;
            }
            radius += 8;
            angle += 1.8849558;
        } else {
            radius += 4;
            angle += std::f32::consts::FRAC_PI_4;
        }
    }
    sites
}
fn far_stronghold(seed: u64, (x, z): Coords) -> Option<Coords> {
    let (u, v) = (x.div_euclid(200) * 200, z.div_euclid(200) * 200);
    let s = ((u + 100) as u32)
        .wrapping_mul(0x9babeb51)
        .wrapping_add(((v + 100) as u32).wrapping_mul(0xbe68aeb9))
        .wrapping_add(seed as u32)
        .wrapping_add(0x05d534e7);
    let mut r = Mt::bedrock(s);
    let p = (
        u + 50 + (r.next() % 100) as i32,
        v + 50 + (r.next() % 100) as i32,
    );
    (r.float() < 0.25).then_some(p)
}
pub(super) fn native_villages(
    chunk: &mut Chunk,
    seed: u64,
    key: Coords,
    c: &Climate,
    v: &super::jigsaw::Villages,
    mut height: impl FnMut(Coords) -> i32,
) {
    let mut spread = VILLAGE;
    spread.5 = v.range;
    spread.nearby(seed, key, |start| {
        let b = biome(c, start, 7);
        if village(b) {
            let (_, rng) = spread.draw(
                seed,
                start.0.div_euclid(spread.2),
                start.1.div_euclid(spread.2),
            );
            v.place(chunk, key, start, b, rng, &mut height);
        }
    });
}
pub(super) fn place(
    chunk: &mut Chunk,
    seed: u64,
    key: Coords,
    c: &Climate,
    starts: &OnceLock<Vec<Coords>>,
    native: bool,
) {
    let mut mt = Mt::bedrock(seed as u32);
    let (a, b) = (mt.next() >> 1, mt.next() >> 1);
    for x in key.0 - 1..=key.0 + 1 {
        for z in key.1 - 1..=key.1 + 1 {
            let p = (x, z);
            let mut r =
                Mt::bedrock((x as u32).wrapping_mul(a) ^ (z as u32).wrapping_mul(b) ^ seed as u32);
            r.next();
            if r.float() < 0.004 && (r.next() % 80) < x.unsigned_abs().max(z.unsigned_abs()) {
                Site::new(chunk, key, p, -45 + (r.next() % 72) as i32).mine();
            }
            let mut r = Random::new(seed ^ hash(p));
            let (u, v) = (r.bound(16), r.bound(16));
            let (wx, wz) = (x * 16 + u, z * 16 + v);
            if (wx - key.0 * 16).clamp(-2, 17) != wx - key.0 * 16
                || (wz - key.1 * 16).clamp(-2, 17) != wz - key.1 * 16
            {
                continue;
            }
            let col = c.column(wx.into(), wz.into());
            if matches!(col.biome.surface, 2 | 17 | 130) {
                let y = (col.depth * 128.).round() as i32;
                if (63..=128).contains(&y)
                    && Random::new(seed ^ (wx + wz + y) as u64).bound(501) == 0
                {
                    Site::new(chunk, key, p, y).shift(u - 8, v - 8).well();
                }
            }
        }
    }
    let mut rng = Random::new(seed ^ hash(key));
    if rng.bound(64) == 0 && matches!(chunk.biomes[136].surface, 2 | 6 | 17 | 130 | 191) {
        let h = (chunk.ground[136] - 15 - rng.bound(11)).max(10);
        Site::new(chunk, key, key, h).fossil();
    }
    for p in starts
        .get_or_init(|| initial_strongholds(seed, c))
        .iter()
        .copied()
        .chain(far_stronghold(seed, key))
    {
        if p.0.abs_diff(key.0) <= 2 && p.1.abs_diff(key.1) <= 2 {
            Site::new(chunk, key, p, -32).stronghold();
        }
    }
    for spread in SPREADS {
        if native && spread.0 == Village {
            continue;
        }
        spread.nearby(seed, key, |p| {
            let kind = spread.0;
            let b = biome(c, p, 7);
            if !fits(kind, b) {
                return;
            }
            let (x, z) = ((p.0 * 16 + 8) as f64, (p.1 * 16 + 8) as f64);
            let col = c.column(x, z);
            let mut rng = Random::new(seed ^ hash(p));
            let y = match kind {
                City if col.biome.at(128) != 190 => return,
                City => -51,
                Trial => -40 + rng.bound(20),
                Monument => {
                    for a in -7i32..=7 {
                        for d in -7i32..=7 {
                            let id = c
                                .column(x + f64::from(a * 4), z + f64::from(d * 4))
                                .biome
                                .surface;
                            if !ocean(id) || (a.abs().max(d.abs()) <= 4 && !fits(Monument, id)) {
                                return;
                            }
                        }
                    }
                    39
                }
                _ => {
                    let approx = (col.depth * 128.) as i32;
                    let mut h = approx.clamp(0, 280);
                    while h < 290 && c.slope(&col, x, h.into(), z) > 0. {
                        h += 1;
                    }
                    while h > 0 && c.slope(&col, x, h.into(), z) <= 0. {
                        h -= 1;
                    }
                    if h < 63
                        && matches!(kind, Village | Tower | Mansion | Trail | Scattered)
                        && !matches!(b, 6 | 191)
                    {
                        return;
                    }
                    if kind == Treasure {
                        h -= 3;
                    }
                    if kind == Trail {
                        h -= 6;
                    }
                    h.clamp(0, 285)
                }
            };
            let mut site = Site::new(chunk, key, p, y);
            match kind {
                Village => site.village(b, &mut rng),
                Tower => site.tower(),
                Scattered => match b {
                    2 | 17 | 130 => site.pyramid(),
                    12 | 30 | 184 => site.igloo(),
                    6 | 191 => site.hut(),
                    _ => site.temple(),
                },
                Treasure => site.treasure(),
                OceanRuin => site.ruin(true),
                Ship => site.ship(),
                Portal => site.portal(),
                Monument => site.monument(),
                Trail => site.ruin(false),
                Trial => site.chambers(),
                City => site.city(),
                Mansion => site.mansion(),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::{offset, surface::block, Generator, AIR, MIN};
    use super::*;
    #[test]
    fn bedrock_village_candidates_match_pnx() {
        // BedrockRandom and StructureRandomSpreadPlacement, positive and
        // negative regions. The Java placement seed uses only the low word.
        for (seed, a, b) in [
            (0, (9, 14), (-27, 42)),
            (12345, (10, 5), (-11, 41)),
            (-879462, (24, 16), (-17, 34)),
            (i64::MAX, (14, 2), (-17, 54)),
        ] {
            assert_eq!(VILLAGE.candidate(seed as u64, 0, 0), a);
            assert_eq!(VILLAGE.candidate(seed as u64, -1, 1), b);
            let mut nearby = vec![];
            VILLAGE.nearby(seed as u64, b, |p| nearby.push(p));
            assert_eq!(nearby, [b]);
        }
    }

    #[test]
    fn all_plans_map_to_bedrock_states() {
        let g = Generator::new(1);
        let mut chunk = g.generate((0, 0));
        chunk.blocks.resize(384 * 256, AIR as u16);
        let mut site = Site::new(&mut chunk, (0, 0), (0, 0), 75);
        site.city();
        site.chambers();
        site.stronghold();
        site.mine();
        site.monument();
        site.ship();
        site.ruin(false);
        site.ruin(true);
        site.portal();
        site.fossil();
        site.treasure();
        site.mansion();
        site.tower();
        site.temple();
        site.hut();
        site.igloo();
        site.pyramid();
        for b in [1, 2, 5, 12, 35] {
            site.village(b, &mut Random::new(1));
        }
        assert_eq!(
            chunk.blocks[offset(8, 75, 8)],
            *super::super::overworld::WATER
        );
        assert_eq!(
            chunk.blocks[offset(8, MIN, 8)],
            crate::bedrock::world::BEDROCK as u16
        );
    }
    #[test]
    fn village_1977_crosses_chunk_boundary_without_order_dependence() {
        let g = Generator::new(1977);
        assert_eq!(VILLAGE.candidate(1977, 0, 0), (4, 1));
        let north = g.chunk((4, 0));
        let center = g.chunk((4, 1));
        assert_eq!(center.at(8, 68, 8), *super::super::overworld::WATER);
        assert_eq!(center.at(8, 72, 8), block("sandstone"));
        assert_eq!(north.at(8, 68, 15), block("grass_path"));
        assert_eq!(center.at(8, 68, 0), block("grass_path"));
        let other = Generator::new(1977);
        assert_eq!(other.chunk((4, 1)).blocks, center.blocks);
        assert_eq!(other.chunk((4, 0)).blocks, north.blocks);
        let [x, y, z] = g.spawn().unwrap();
        assert!((x - 72).abs() <= 75 && (z - 24).abs() <= 75 && y >= 64);
        println!("seed 1977 spawn {x} {y} {z}");
    }
}
