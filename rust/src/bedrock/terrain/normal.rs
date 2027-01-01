//! Seeded normal overworld. The generator version is pinned by the world
//! marker because only player changes are persisted. See POWERNUKKITX.md.
mod aquifer;
mod caves;
mod climate;
mod features;
pub(super) mod jigsaw;
mod loot;
mod noise;
mod overworld;
mod random;
mod structures;
mod surface;

use super::{coords, encode_subchunk, index, Coords, Edits, Packet, Pos, AIR};
use climate::{Biome, Climate};
use noise::{lerp, Random};
use std::sync::{Arc, Mutex};

const CACHE_SIZE: usize = 128;
const SEA: i32 = 63;
const MIN: i32 = -64;
const HEIGHT: usize = 384;
type Field = [f64; 4];

pub(super) struct Generator {
    seed: u64,
    climate: Climate,
    current: Option<Box<overworld::Overworld>>,
    cache: Mutex<Cache>,
}
#[derive(Default)]
struct Cache {
    clock: u64,
    entries: std::collections::HashMap<Coords, (u64, Arc<Chunk>)>,
}
pub(super) struct Chunk {
    loot: Vec<(usize, &'static str)>,
    blocks: Vec<u16>,
    biomes: [Biome; 256],
    ground: [i32; 256],
}
fn offset(x: usize, y: i32, z: usize) -> usize {
    (((y - MIN) as usize >> 4) << 12) | (x << 8) | (z << 4) | (y as usize & 15)
}
impl Generator {
    pub fn new(seed: i64) -> Self {
        let mut g = Self::legacy(seed);
        g.current = Some(Box::new(overworld::Overworld::new(g.seed)));
        g
    }
    pub fn with_villages(seed: i64, villages: jigsaw::Villages) -> Self {
        let mut g = Self::new(seed);
        g.current.as_mut().unwrap().villages = Some(villages);
        g
    }
    pub fn legacy(seed: i64) -> Self {
        Self {
            seed: seed as u64,
            climate: Climate::new(seed as u64),
            current: None,
            cache: Mutex::default(),
        }
    }
    pub fn spawn(&self) -> anyhow::Result<Pos> {
        // Filter ocean candidates cheaply, then check actual blocks after
        // decoration. Never spawn inside a canopy or on the ocean floor.
        let snow = crate::bedrock::states::first("snow_layer").unwrap() as u16;
        for radius in 0i32..=32 {
            for i in -radius..=radius {
                for (dx, dz) in [(i, -radius), (i, radius), (-radius, i), (radius, i)] {
                    let (x, z) = (dx * 64 + 8, dz * 64 + 8);
                    if self.climate.column(x.into(), z.into()).depth < 0.51 {
                        continue;
                    }
                    let chunk = self.chunk((x >> 4, z >> 4));
                    for i in (0..256).map(|i| (i + 136) % 256) {
                        let y = chunk.ground[i];
                        if !(SEA..310).contains(&y) {
                            continue;
                        }
                        let (a, b) = (i >> 4, i & 15);
                        let y =
                            y + i32::from(self.current.is_some() && chunk.at(a, y + 1, b) == snow);
                        if chunk.at(a, y, b) != AIR as u16
                            && !overworld::liquid(chunk.at(a, y, b))
                            && (y + 1..=y + 3).all(|h| chunk.at(a, h, b) == AIR as u16)
                        {
                            return Ok([x - 8 + a as i32, y + 1, z - 8 + b as i32]);
                        }
                    }
                }
            }
        }
        anyhow::bail!("could not find dry normal world spawn")
    }
    pub fn get(&self, pos: Pos) -> i32 {
        if !(MIN..320).contains(&pos[1]) {
            return AIR;
        }
        let chunk = self.chunk(coords(pos));
        let i = (((pos[1] - MIN) as usize >> 4) << 12) + usize::from(index(pos));
        chunk.blocks.get(i).map_or(AIR, |id| i32::from(*id))
    }
    pub fn chunk(&self, key: Coords) -> Arc<Chunk> {
        {
            let mut cache = self.cache.lock().unwrap();
            cache.clock += 1;
            let now = cache.clock;
            if let Some((time, chunk)) = cache.entries.get_mut(&key) {
                *time = now;
                return chunk.clone();
            }
        }
        let chunk = Arc::new(self.generate(key));
        let mut cache = self.cache.lock().unwrap();
        let now = cache.clock;
        if cache.entries.len() >= CACHE_SIZE {
            let oldest = *cache.entries.iter().min_by_key(|(_, v)| v.0).unwrap().0;
            cache.entries.remove(&oldest);
        }
        cache.entries.insert(key, (now, chunk.clone()));
        chunk
    }
    fn generate(&self, (cx, cz): Coords) -> Chunk {
        let mut chunk = if let Some(world) = &self.current {
            world.generate(&self.climate, (cx, cz))
        } else {
            self.generate_legacy((cx, cz))
        };
        while chunk
            .blocks
            .last_chunk::<4096>()
            .is_some_and(|s| s.iter().all(|&v| v == AIR as u16))
        {
            chunk.blocks.truncate(chunk.blocks.len() - 4096);
        }
        chunk.blocks.shrink_to_fit();
        chunk
    }
    fn generate_legacy(&self, (cx, cz): Coords) -> Chunk {
        // Shared 4x8x4 lattice corners are sampled in world coordinates,
        // including the far edge of negative chunks.
        let mut grid = Vec::with_capacity(25);
        for a in 0..5 {
            for b in 0..5 {
                let x = f64::from(cx) * 16. + f64::from(a * 4);
                let z = f64::from(cz) * 16. + f64::from(b * 4);
                let col = self.climate.column(x, z);
                let mut values = [[-1., 1., 1., 1.]; 49];
                for (i, value) in values.iter_mut().enumerate() {
                    let y = MIN + (i as i32) * 8;
                    if y >= (col.depth * 128. + 64.).max(96.) as i32 {
                        break;
                    }
                    *value = self.climate.density(&col, x, y.into(), z);
                }
                grid.push((col.biome, values));
            }
        }
        let mut chunk = Chunk {
            loot: Vec::new(),
            blocks: vec![AIR as u16; HEIGHT * 256],
            biomes: std::array::from_fn(|i| grid[(i >> 6) * 5 + ((i & 15) >> 2)].0),
            ground: [MIN; 256],
        };
        let mut r = Random::new(self.seed ^ ((cx as u64) << 32) ^ u64::from(cz as u32));
        let mix =
            |a: Field, b: Field, t: f64| -> Field { std::array::from_fn(|i| lerp(a[i], b[i], t)) };
        for x in 0..16 {
            for z in 0..16 {
                let i = (x / 4) * 5 + z / 4;
                let plane = |k: usize| {
                    let row = |j: usize| mix(grid[j].1[k], grid[j + 1].1[k], (z % 4) as f64 * 0.25);
                    mix(row(i), row(i + 5), (x % 4) as f64 * 0.25)
                };
                let mut lo = plane(0);
                let mut values = [[0.; 4]; HEIGHT];
                for k in 0..48 {
                    let hi = plane(k + 1);
                    for j in 0..8 {
                        values[k * 8 + j] = mix(lo, hi, j as f64 * 0.125);
                    }
                    lo = hi;
                }
                chunk.surface(x, z, &values, &mut r);
            }
        }
        chunk.populate(&mut r);
        chunk
    }
}
impl Chunk {
    pub(super) fn biome_at(&self, [x, y, z]: Pos) -> i32 {
        let i = ((x & 15) << 4 | (z & 15)) as usize;
        self.biomes[i].at(self.ground[i] - y)
    }
    fn at(&self, x: usize, y: i32, z: usize) -> u16 {
        self.blocks
            .get(offset(x, y, z))
            .copied()
            .unwrap_or(AIR as u16)
    }
    pub fn encode(&self, p: &mut Packet, edits: Option<&Edits>) -> u32 {
        let count = (self.blocks.len() / 4096).max(
            edits
                .and_then(|e| e.keys().next_back())
                .map_or(0, |sy| (sy + 5) as usize),
        );
        let mut previous = None;
        for i in 0..count {
            let mut section = [AIR; 4096];
            if let Some(data) = self.blocks.get(i * 4096..(i + 1) * 4096) {
                for (v, &id) in section.iter_mut().zip(data) {
                    *v = i32::from(id);
                }
            }
            if let Some(changes) = edits.and_then(|e| e.get(&(i as i32 - 4))) {
                for &(idx, id) in changes.iter() {
                    section[idx as usize] = id;
                }
            }
            if section.iter().all(|v| *v == AIR) {
                p.raw(&[8, 0]);
            } else {
                encode_subchunk(p, &section);
            }
        }
        for sy in -4..20 {
            let ids = std::array::from_fn(|i: usize| {
                self.biomes[i >> 4].at(self.ground[i >> 4] - (sy * 16 + (i & 15) as i32))
            });
            if previous.as_ref() == Some(&ids) {
                p.raw(&[255]); // same biome palette as the previous section
            } else {
                let palette = super::write_palette(p, &ids, true);
                for id in palette {
                    p.int(id)
                }
                previous = Some(ids);
            }
        }
        p.raw(&[0]);
        count as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{wire::Reader, world::BEDROCK};

    #[test]
    fn dry_spawn_across_signed_seeds() {
        for seed in (-14..16).chain([i64::MIN, i64::MAX]) {
            let g = Generator::new(seed);
            let [x, y, z] = g.spawn().unwrap();
            let ground = g.get([x, y - 1, z]);
            assert!(
                ground != AIR && !overworld::liquid(ground as u16),
                "seed {seed}"
            );
            assert!((y..y + 3).all(|h| g.get([x, h, z]) == AIR), "seed {seed}");
        }
    }

    // Decode network palette headers and bit packing independently.
    fn palette(r: &mut Reader, header: u8) -> anyhow::Result<Vec<i32>> {
        let bits = usize::from(header >> 1);
        assert_eq!(header & 1, 1);
        if bits == 0 {
            return Ok(vec![r.int()?; 4096]);
        }
        let per_word = 32 / bits;
        let words = r.take(4096usize.div_ceil(per_word) * 4)?;
        let ids = (0..r.int()?)
            .map(|_| r.int())
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok((0..4096)
            .map(|i| {
                let at = (i / per_word) * 4;
                let word = u32::from_le_bytes(words[at..at + 4].try_into().unwrap());
                ids[(word as usize >> ((i % per_word) * bits)) & ((1 << bits) - 1)]
            })
            .collect())
    }
    #[test]
    fn normal_chunk_palettes_match_server_blocks_and_biomes() -> anyhow::Result<()> {
        let g = Generator::new(12345);
        let c = g.chunk((-2, 3));
        let mut p = Packet::default();
        let count = c.encode(&mut p, None);
        assert!((8..=24).contains(&count));
        let mut r = Reader(&p.0);
        for s in 0..count as i32 {
            assert_eq!(r.take(2)?, [8, 1]);
            let header = r.byte()?;
            let ids = palette(&mut r, header)?;
            for (i, id) in ids.iter().enumerate() {
                assert_eq!(*id, i32::from(c.blocks[s as usize * 4096 + i]));
            }
            for i in [0, 100, 1681, 4095] {
                let y = MIN + s * 16 + (i & 15);
                assert_eq!(
                    g.get([-32 + (i >> 8), y, 48 + ((i >> 4) & 15)]),
                    ids[i as usize]
                );
            }
        }
        let mut ids = vec![];
        for sy in -4..20 {
            let header = r.byte()?;
            if header != 255 {
                ids = palette(&mut r, header)?;
            }
            assert_eq!(ids.len(), 4096);
            for (i, id) in ids.iter().enumerate() {
                let col = i >> 4;
                assert_eq!(
                    *id,
                    c.biomes[col].at(c.ground[col] - sy * 16 - (i & 15) as i32)
                );
            }
        }
        assert_eq!(r.take(1)?, [0]);
        r.end()
    }
    #[test]
    fn normal_terrain_depends_on_seed_and_not_cache_order() {
        let g = Generator::new(-27);
        let a = g.chunk((-1, 0));
        assert!((0..16).all(|i| a.at(i, MIN, 0) == BEDROCK as u16));
        let floors: Vec<_> = (0..256)
            .map(|i| {
                (MIN..=a.ground[i])
                    .rev()
                    .find(|&y| {
                        let id = a.at(i / 16, y, i % 16);
                        id != AIR as u16 && !overworld::liquid(id)
                    })
                    .unwrap()
            })
            .collect();
        assert_ne!(floors.iter().min(), floors.iter().max());
        assert_ne!(a.blocks, Generator::new(42).chunk((-1, 0)).blocks);
        g.cache.lock().unwrap().entries.clear();
        g.chunk((0, 0));
        assert_eq!(g.chunk((-1, 0)).blocks, a.blocks);
    }
}
