//! Sparse edits on top of the flat generator. Encode only modified subchunks.
mod storage;
use super::environment::Environment;
use super::{
    wire::Packet,
    world::{self, AIR, BEDROCK, DIRT, GRASS_BLOCK},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Mutex,
};
use storage::Storage;
use tokio::sync::broadcast;

pub type Pos = [i32; 3];
type Coords = (i32, i32);
type Edits = BTreeMap<i32, BTreeMap<usize, i32>>;
pub struct Terrain {
    pub(super) environment: Mutex<Environment>,
    chunks: Mutex<HashMap<Coords, Edits>>,
    updates: broadcast::Sender<Pos>,
    dirty: Mutex<HashSet<Coords>>,
    storage: Mutex<Option<Storage>>,
}
impl Default for Terrain {
    fn default() -> Self {
        Self {
            environment: Mutex::new(Environment::new(0, 2)),
            chunks: Mutex::default(),
            dirty: Mutex::default(),
            storage: Mutex::default(),
            updates: broadcast::channel(2048).0,
        }
    }
}
pub fn generated(y: i32) -> i32 {
    match y {
        0 => BEDROCK,
        1 | 2 => DIRT,
        3 => GRASS_BLOCK,
        _ => AIR,
    }
}
fn coords([x, _, z]: Pos) -> Coords {
    (x >> 4, z >> 4)
}
fn index([x, y, z]: Pos) -> usize {
    (((x & 15) << 8) | ((z & 15) << 4) | (y & 15)) as usize
}
fn lookup(chunk: Option<&Edits>, pos: Pos) -> i32 {
    chunk
        .and_then(|c| c.get(&(pos[1] >> 4)))
        .and_then(|s| s.get(&index(pos)))
        .copied()
        .unwrap_or_else(|| generated(pos[1]))
}
impl Terrain {
    // Search the destination column for two free blocks, as in World::getSafeSpawn.
    // The flat-world subset treats non-air blocks as full cubes.
    pub fn safe_spawn(&self, [x, y, z]: Pos) -> super::Pose {
        let mut y = y.clamp(-64, 318);
        let chunks = self.chunks.lock().unwrap();
        let chunk = chunks.get(&coords([x, y, z]));
        let air = |y| lookup(chunk, [x, y, z]) == AIR;
        while y > -64 && air(y) {
            y -= 1;
        }
        while y < 320 && (!air(y) || !air(y + 1)) {
            y += 1;
        }
        super::Pose {
            position: [x as f32 + 0.5, y as f32 + world::EYE_HEIGHT, z as f32 + 0.5],
            rotation: [0.0; 3],
        }
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Pos> {
        self.updates.subscribe()
    }
    pub fn get(&self, pos: Pos) -> i32 {
        lookup(self.chunks.lock().unwrap().get(&coords(pos)), pos)
    }
    pub fn change(&self, pos: Pos, expected: i32, new: i32) -> bool {
        if !(-64..320).contains(&pos[1]) || new == expected {
            return false;
        }
        let mut chunks = self.chunks.lock().unwrap();
        let coord = coords(pos);
        if lookup(chunks.get(&coord), pos) != expected {
            return false;
        }
        let sy = pos[1] >> 4;
        let chunk = chunks.entry(coord).or_default();
        let sub = chunk.entry(sy).or_default();
        if new == generated(pos[1]) {
            sub.remove(&index(pos));
            if sub.is_empty() {
                chunk.remove(&sy);
            }
            if chunk.is_empty() {
                chunks.remove(&coord);
            }
        } else {
            sub.insert(index(pos), new);
        }
        self.dirty.lock().unwrap().insert(coord);
        let _ = self.updates.send(pos);
        true
    }
    pub fn update(&self, pos: Pos) -> Packet {
        let mut p = Packet::new(0x15);
        for coord in pos {
            p.int(coord)
        }
        p.uint(self.get(pos) as u32);
        p.uint(3);
        p.uint(0);
        p
    }
    pub fn chunk(&self, x: i32, z: i32) -> Packet {
        let edits = self.chunks.lock().unwrap().get(&(x, z)).cloned();
        let mut p = Packet::new(0x3a);
        p.int(x);
        p.int(z);
        p.int(0);
        let mut data = Packet::default();
        let (count, bytes) = if let Some(edits) = edits {
            let top = edits.keys().next_back().copied().unwrap_or_default().max(0);
            for sy in -4..=top {
                if sy != 0 && !edits.contains_key(&sy) {
                    data.raw(&[8, 0]);
                    continue;
                }
                let blocks = blocks(&edits, sy);
                encode_subchunk(&mut data, &blocks);
            }
            world::biomes(&mut data);
            ((top + 5) as u32, data.0.as_slice())
        } else {
            (5, world::flat_payload())
        };
        p.uint(count);
        p.raw(&[0; 3]);
        p.bytes(bytes);
        p.raw(&[0]);
        p
    }
}

fn blocks(edits: &Edits, sy: i32) -> [i32; 4096] {
    let mut blocks = [AIR; 4096];
    if sy == 0 {
        for column in blocks.as_chunks_mut::<16>().0 {
            column[..4].copy_from_slice(&[BEDROCK, DIRT, DIRT, GRASS_BLOCK]);
        }
    }
    if let Some(changes) = edits.get(&sy) {
        for (&i, &block) in changes {
            blocks[i] = block;
        }
    }
    blocks
}

// Network subchunk v8 uses complete palette indices per word. E.g. three
// bits per block leaves two unused bits at the high end of every 32-bit word.
fn encode_subchunk(p: &mut Packet, blocks: &[i32; 4096]) {
    let palette = write_words(p, blocks, true);
    for block in palette {
        p.int(block)
    }
}
fn write_words(p: &mut Packet, blocks: &[i32; 4096], network: bool) -> Vec<i32> {
    let mut palette = Vec::new();
    let mut map = HashMap::new();
    let mut values = [0u16; 4096];
    for (n, &id) in blocks.iter().enumerate() {
        values[n] = *map.entry(id).or_insert_with(|| {
            let value = palette.len() as u16;
            palette.push(id);
            value
        });
    }
    let bits = [0usize, 1, 2, 3, 4, 5, 6, 8, 16]
        .into_iter()
        .find(|bits| palette.len() <= (1 << bits))
        .unwrap();
    p.raw(&[8, 1, ((bits << 1) as u8) | network as u8]);
    if let Some(per_word) = 32usize.checked_div(bits) {
        for group in values.chunks(per_word) {
            let mut word = 0u32;
            for (i, &value) in group.iter().enumerate() {
                word |= u32::from(value) << (i * bits);
            }
            p.raw(&word.to_le_bytes());
        }
        if network {
            p.int(palette.len() as i32)
        } else {
            p.raw(&(palette.len() as u32).to_le_bytes())
        }
    }
    palette
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::wire::Reader;
    #[test]
    fn palette_indices_round_trip() -> anyhow::Result<()> {
        for (n, bits) in [
            (1, 0),
            (2, 1),
            (3, 2),
            (5, 3),
            (10, 4),
            (25, 5),
            (41, 6),
            (79, 8),
            (300, 16),
        ] {
            let mut blocks = [0; 4096];
            for (i, v) in blocks.iter_mut().enumerate() {
                *v = 5000 + (i % n) as i32;
            }
            let mut p = Packet::default();
            encode_subchunk(&mut p, &blocks);
            let mut r = Reader(&p.0);
            assert_eq!(r.take(3)?, [8, 1, (bits * 2 + 1) as u8]);
            if let Some(per_word) = 32usize.checked_div(bits) {
                for group in blocks.chunks(per_word) {
                    let word = u32::from_le_bytes(r.take(4)?.try_into()?);
                    for (i, &value) in group.iter().enumerate() {
                        let index = (word >> (i * bits)) & ((1 << bits) - 1);
                        assert_eq!(index as i32 + 5000, value);
                    }
                }
                assert_eq!(r.int()?, n as i32);
            }
            for i in 0..n {
                assert_eq!(r.int()?, 5000 + i as i32)
            }
            r.end()?;
        }
        Ok(())
    }
    #[test]
    fn edited_chunk_and_cleanup() -> anyhow::Result<()> {
        let terrain = Terrain::default();
        let initial = terrain.chunk(-2, -1);
        let mut updates = terrain.subscribe();
        for pos in [[-17, -64, -1], [-17, 3, -1], [-17, 319, -1]] {
            let old = generated(pos[1]);
            assert!(terrain.change(pos, old, 123));
            assert_eq!(updates.try_recv()?, pos);
            assert_eq!(terrain.get(pos), 123);
            assert!(!terrain.change(pos, old, 321));
            assert_ne!(terrain.chunk(-2, -1).0, initial.0);
            assert_eq!(terrain.get([-16, pos[1], -1]), old);
            assert!(terrain.change(pos, 123, old));
            assert_eq!(updates.try_recv()?, pos);
            assert_eq!(terrain.chunk(-2, -1).0, initial.0);
        }
        assert!(terrain.chunks.lock().unwrap().is_empty());
        assert!(!terrain.change([0, 320, 0], AIR, DIRT));
        Ok(())
    }
}
