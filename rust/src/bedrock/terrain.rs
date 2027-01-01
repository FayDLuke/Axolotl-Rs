//! Sparse edits over a world-specific, immutable generator.
mod normal;
mod storage;
use super::inventory::containers::{chests::chest, Container, Contents, EMPTY};
pub(super) use storage::pnx::visit_states;
type Containers = HashMap<Pos, Arc<Contents>>;
use super::environment::Environment;
use super::{
    wire::Packet,
    world::{self, AIR, BEDROCK, DIRT, GRASS_BLOCK},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
};
use storage::Storage;
use tokio::sync::broadcast;

pub type Pos = [i32; 3];
type Coords = (i32, i32);
// At most 4096 changes per section. Keep entries sorted by local index.
// Streaming a chunk or saving it shares snapshots until the next mutation.
type Section = Vec<(u16, i32)>;
type Edits = BTreeMap<i32, Arc<Section>>;

#[derive(serde::Serialize)]
pub(super) struct Counts {
    pub chunks: usize,
    pub sections: usize,
    pub changes: usize,
    pub reserved_bytes: usize,
    pub dirty_chunks: usize,
}

// Keep both states from the successful edit. A later edit may have already
// replaced the block by the time another viewer processes this notification.
#[derive(Clone, Copy)]
pub(super) struct BlockChange {
    pub pos: Pos,
    before: i32,
    after: i32,
}
impl BlockChange {
    pub(super) fn append_chests(self, terrain: &Terrain, out: &mut Vec<Packet>) {
        if !chest(self.before) && !chest(self.after) {
            return;
        }
        // Removing one member of a row of three can also pair the remaining two.
        for (dx, dz) in [
            (0, 0),
            (1, 0),
            (-1, 0),
            (0, 1),
            (0, -1),
            (2, 0),
            (-2, 0),
            (0, 2),
            (0, -2),
        ] {
            let [x, y, z] = self.pos;
            let pos = [x + dx, y, z + dz];
            if chest(terrain.get(pos)) {
                out.push(terrain.chest_update(pos));
            }
        }
    }
    pub fn append(self, out: &mut Vec<Packet>) {
        out.push(block_update(self.pos, self.after));
        if self.after == AIR && super::fluids::liquid(self.before).is_none() {
            // LevelEvent::PARTICLE_DESTROY plays both the material sound
            // and the debris effect. A separate break sound would double it.
            out.push(super::world_event::level_event(
                2001,
                self.pos.map(|n| n as f32 + 0.5),
                self.before,
            ));
        }
    }
}

pub struct Terrain {
    normal: Option<normal::Generator>,
    pnx: Option<storage::pnx::Snapshot>,
    pub(super) environment: Mutex<Environment>,
    chunks: Mutex<HashMap<Coords, Edits>>,
    updates: broadcast::Sender<BlockChange>,
    dirty: Mutex<HashSet<Coords>>,
    storage: Mutex<Option<Storage>>,
    containers: Mutex<HashMap<Coords, Containers>>,
    pub(super) ticking: Mutex<super::simulation::Ticks>,
}
impl Default for Terrain {
    fn default() -> Self {
        Self {
            normal: None,
            pnx: None,
            environment: Mutex::new(Environment::new(0, 2)),
            chunks: Mutex::default(),
            dirty: Mutex::default(),
            storage: Mutex::default(),
            containers: Mutex::default(),
            ticking: Mutex::default(),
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
fn index([x, y, z]: Pos) -> u16 {
    (((x & 15) << 8) | ((z & 15) << 4) | (y & 15)) as u16
}
impl Terrain {
    pub(super) fn populated(&self, pos: Pos) -> bool {
        self.pnx
            .as_ref()
            .is_none_or(|base| base.contains(coords(pos)))
    }
    fn original(&self, pos: Pos) -> i32 {
        if let Some(world) = &self.pnx {
            return world.get(pos);
        }
        self.normal
            .as_ref()
            .map_or_else(|| generated(pos[1]), |g| g.get(pos))
    }
    fn lookup(&self, chunk: Option<&Edits>, pos: Pos) -> i32 {
        chunk
            .and_then(|c| c.get(&(pos[1] >> 4)))
            .and_then(|s| {
                s.binary_search_by_key(&index(pos), |e| e.0)
                    .ok()
                    .map(|i| s[i].1)
            })
            .unwrap_or_else(|| self.original(pos))
    }
    pub(super) fn counts(&self) -> Counts {
        let chunks = self.chunks.lock().unwrap();
        let mut counts = Counts {
            chunks: chunks.len(),
            sections: 0,
            changes: 0,
            reserved_bytes: 0,
            dirty_chunks: self.dirty.lock().unwrap().len(),
        };
        for section in chunks.values().flat_map(|chunk| chunk.values()) {
            counts.sections += 1;
            counts.changes += section.len();
            counts.reserved_bytes += section.capacity() * std::mem::size_of::<(u16, i32)>();
        }
        counts
    }
    pub(super) fn compact(&self) -> (usize, usize) {
        let mut chunks = self.chunks.lock().unwrap();
        let mut count = 0;
        let mut bytes = 0;
        for section in chunks.values_mut().flat_map(|chunk| chunk.values_mut()) {
            // Never copy a snapshot still held by a sender or autosave.
            if let Some(entries) = Arc::get_mut(section) {
                let before = entries.capacity();
                entries.shrink_to_fit();
                if entries.capacity() < before {
                    count += 1;
                    bytes += (before - entries.capacity()) * std::mem::size_of::<(u16, i32)>();
                }
            }
        }
        chunks.shrink_to_fit();
        self.dirty.lock().unwrap().shrink_to_fit();
        (count, bytes)
    }
    pub(super) fn biome_at(&self, pos: Pos) -> i32 {
        if let Some(snapshot) = &self.pnx {
            return snapshot.biome_at(pos);
        }
        self.normal
            .as_ref()
            .map_or(1, |g| g.chunk(coords(pos)).biome_at(pos))
    }

    // Search the destination column for two free blocks.
    pub fn safe_spawn(&self, [x, y, z]: Pos) -> super::Pose {
        let mut y = y.clamp(-64, 318);
        let chunks = self.chunks.lock().unwrap();
        let chunk = chunks.get(&coords([x, y, z]));
        let air = |y| self.lookup(chunk, [x, y, z]) == AIR;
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
    pub(super) fn subscribe(&self) -> broadcast::Receiver<BlockChange> {
        self.updates.subscribe()
    }
    // Keep a single read view for a bounded route search. The callback
    // must use its lookup argument exclusively while the chunk lock is held.
    pub(super) fn read_blocks<T>(&self, read: impl FnOnce(&dyn Fn(Pos) -> i32) -> T) -> T {
        let chunks = self.chunks.lock().unwrap();
        read(&|pos| self.lookup(chunks.get(&coords(pos)), pos))
    }
    pub fn get(&self, pos: Pos) -> i32 {
        self.lookup(self.chunks.lock().unwrap().get(&coords(pos)), pos)
    }
    pub(super) fn container(&self, pos: Pos) -> Arc<Contents> {
        let coord = coords(pos);
        let mut containers = self.containers.lock().unwrap();
        if let Some(found) = containers.get(&coord).and_then(|c| c.get(&pos)) {
            return found.clone();
        }
        let Some(items) = self.normal.as_ref().and_then(|g| g.loot(pos)) else {
            return EMPTY.clone();
        };
        containers
            .entry(coord)
            .or_default()
            .insert(pos, items.clone());
        self.dirty.lock().unwrap().insert(coord);
        items
    }
    pub(super) fn set_container(&self, pos: Pos, contents: Arc<Contents>) -> Arc<Contents> {
        self.store(&mut self.containers.lock().unwrap(), pos, contents)
    }
    pub(super) fn publish_pair(
        &self,
        positions: [Pos; 2],
        values: [Arc<Contents>; 2],
    ) -> [Arc<Contents>; 2] {
        let result = {
            let mut containers = self.containers.lock().unwrap();
            let [a, b] = values;
            [
                self.store(&mut containers, positions[0], a),
                self.store(&mut containers, positions[1], b),
            ]
        };
        for pos in positions {
            self.notify_comparators(pos);
        }
        result
    }
    fn store(
        &self,
        containers: &mut HashMap<Coords, Containers>,
        pos: Pos,
        contents: Arc<Contents>,
    ) -> Arc<Contents> {
        let coord = coords(pos);
        let chunk = containers.entry(coord).or_default();
        // Keep a saved empty record at a looted position even after the
        // chest is removed. Otherwise the generator would restock it.
        let value = if contents.empty()
            && contents.1.idle()
            && self
                .normal
                .as_ref()
                .is_some_and(|g| g.loot_table(pos).is_some())
        {
            chunk.insert(pos, EMPTY.clone());
            EMPTY.clone()
        } else if contents.empty() && contents.1.idle() {
            chunk.remove(&pos);
            if chunk.is_empty() {
                containers.remove(&coord);
            }
            EMPTY.clone()
        } else {
            chunk.insert(pos, contents.clone());
            contents
        };
        self.dirty.lock().unwrap().insert(coord);
        value
    }

    pub(super) fn dependent(&self, pos: Pos, id: i32) -> Option<(Pos, i32)> {
        if let Some(pair) =
            super::states::piston_pair(pos, id).or_else(|| super::states::door_partner(pos, id))
        {
            return (self.get(pair.0) == pair.1).then_some(pair);
        }
        let above = [pos[0], pos[1] + 1, pos[2]];
        let block = self.get(above);
        // Roots and stems need their support. Both cells are checked again
        // under the same chunk lock when the break is committed.
        matches!(
            super::states::name(block)?,
            "wheat"
                | "carrots"
                | "potatoes"
                | "beetroot"
                | "nether_wart"
                | "sweet_berry_bush"
                | "pumpkin_stem"
                | "melon_stem"
                | "torchflower_crop"
        )
        .then_some((above, block))
    }
    pub(super) fn remove_block(&self, pos: Pos, id: i32) -> bool {
        if let Some((other, expected)) = self.dependent(pos, id) {
            return self.change_all(&[(pos, id, AIR), (other, expected, AIR)]);
        }
        self.change(pos, id, AIR)
    }
    pub fn change(&self, pos: Pos, expected: i32, new: i32) -> bool {
        self.change_all(&[(pos, expected, new)])
    }

    // Validate all affected positions before writing either half of a door.
    pub(super) fn change_all(&self, edits: &[(Pos, i32, i32)]) -> bool {
        self.edit(edits, None)
    }

    // Only this single-block transaction may detach or restore nonempty storage.
    // The caller holds the players lock, just like container transfers. Keep
    // the chunk locked across both writes so world saves see one snapshot.
    pub(super) fn move_shulker(
        &self,
        pos: Pos,
        block: i32,
        contents: &Arc<Contents>,
        placing: bool,
    ) -> bool {
        if Container::at(block) != Some(Container::Shulker) || contents.empty() {
            return false;
        }
        if placing {
            self.edit(&[(pos, AIR, block)], Some((&EMPTY, contents)))
        } else {
            self.edit(&[(pos, block, AIR)], Some((contents, &EMPTY)))
        }
    }

    // Keep the inventory attached while switching lit states or bottle bits.
    pub(super) fn machine_state(
        &self,
        pos: Pos,
        old: i32,
        new: i32,
        items: &Arc<Contents>,
    ) -> bool {
        Container::machine(old).is_some()
            && Container::machine(old) == Container::machine(new)
            && self.edit(&[(pos, old, new)], Some((items, items)))
    }
    fn edit(
        &self,
        edits: &[(Pos, i32, i32)],
        storage: Option<(&Arc<Contents>, &Arc<Contents>)>,
    ) -> bool {
        let mut chunks = self.chunks.lock().unwrap();
        for (i, &(pos, expected, new)) in edits.iter().enumerate() {
            if !(-64..320).contains(&pos[1])
                || !self.populated(pos)
                || new == expected
                || edits[..i].iter().any(|e| e.0 == pos)
                || self.lookup(chunks.get(&coords(pos)), pos) != expected
                || match storage {
                    Some((before, _)) => !Arc::ptr_eq(&self.container(pos), before),
                    None => !self.container(pos).empty(),
                }
            {
                return false;
            }
        }
        if let Some((_, after)) = storage {
            self.set_container(edits[0].0, after.clone());
        }
        for &(pos, expected, new) in edits {
            if storage.is_none() && Container::machine(expected).is_some() {
                self.set_container(pos, EMPTY.clone());
            }
            let coord = coords(pos);
            let sy = pos[1] >> 4;
            let chunk = chunks.entry(coord).or_default();
            let sub = Arc::make_mut(chunk.entry(sy).or_default());
            let key = index(pos);
            let found = sub.binary_search_by_key(&key, |e| e.0);
            if new == self.original(pos) {
                // The precondition checked above means the old value was an edit.
                sub.remove(found.expect("existing edit"));
                if sub.is_empty() {
                    chunk.remove(&sy);
                }
                if chunk.is_empty() {
                    chunks.remove(&coord);
                }
            } else {
                match found {
                    Ok(i) => sub[i].1 = new,
                    Err(i) => sub.insert(i, (key, new)),
                }
            }
            self.dirty.lock().unwrap().insert(coord);
            let _ = self.updates.send(BlockChange {
                pos,
                before: expected,
                after: new,
            });
            let mut ticks = self.ticking.lock().unwrap();
            ticks.track(pos, new);
            // A stepped dust connection spans two axes. Wake both levels
            // on signal changes and when removing a segment at either end.
            if [expected, new]
                .iter()
                .any(|&id| super::states::name(id) == Some("redstone_wire"))
            {
                for &[x, y, z] in &super::fluids::adjacent(pos)[2..] {
                    for at in [[x, y - 1, z], [x, y + 1, z]] {
                        let id = self.lookup(chunks.get(&coords(at)), at);
                        if super::states::name(id) == Some("redstone_wire") {
                            ticks.wake(at, id);
                        }
                    }
                }
            }
            for p in super::fluids::adjacent(pos) {
                let neighbor = self.lookup(chunks.get(&coords(p)), p);
                ticks.neighbor(p, neighbor, pos);
                if ticks.feeds_support(pos, p, expected, new) {
                    for other in super::fluids::adjacent(p) {
                        let id = self.lookup(chunks.get(&coords(other)), other);
                        if matches!(
                            super::states::name(id),
                            Some("redstone_torch" | "unlit_redstone_torch")
                        ) {
                            ticks.wake(other, id);
                        }
                    }
                }
            }
        }
        true
    }
    pub fn update(&self, pos: Pos) -> Packet {
        block_update(pos, self.get(pos))
    }
    pub fn chunk(&self, x: i32, z: i32) -> Packet {
        let edits = self.chunks.lock().unwrap().get(&(x, z)).cloned();
        let mut p = Packet::new(0x3a);
        p.int(x);
        p.int(z);
        p.int(0);
        let mut data = Packet::default();
        let (count, bytes) = if let Some(world) = &self.pnx {
            let count = world.encode((x, z), &mut data, edits.as_ref());
            for &pos in world.chests((x, z)) {
                let changed = edits
                    .as_ref()
                    .and_then(|sections| sections.get(&(pos[1] >> 4)))
                    .is_some_and(|s| s.binary_search_by_key(&index(pos), |e| e.0).is_ok());
                if !changed {
                    self.chest_nbt(pos, &mut data);
                }
            }
            (count, data.0.as_slice())
        } else if let Some(generator) = &self.normal {
            let count = generator.chunk((x, z)).encode(&mut data, edits.as_ref());
            (count, data.0.as_slice())
        } else if let Some(edits) = &edits {
            let top = edits.keys().next_back().copied().unwrap_or_default().max(0);
            for sy in -4..=top {
                if sy != 0 && !edits.contains_key(&sy) {
                    data.raw(&[8, 0]);
                    continue;
                }
                let blocks = blocks(edits, sy);
                encode_subchunk(&mut data, &blocks);
            }
            world::biomes(&mut data);
            ((top + 5) as u32, data.0.as_slice())
        } else {
            (5, world::flat_payload())
        };
        p.uint(count);
        p.raw(&[0; 3]);
        if let Some(edits) = &edits {
            for (&sy, section) in edits {
                for &(i, id) in section.iter() {
                    if chest(id) {
                        let i = i32::from(i);
                        self.chest_nbt(
                            [
                                16 * x + (i >> 8),
                                16 * sy + (i & 15),
                                16 * z + ((i >> 4) & 15),
                            ],
                            &mut data,
                        );
                    }
                }
            }
            p.bytes(&data.0);
        } else {
            p.bytes(bytes);
        }
        p.raw(&[0]);
        p
    }
}

fn block_update(pos: Pos, block: i32) -> Packet {
    let mut p = Packet::new(0x15);
    for coord in pos {
        p.int(coord)
    }
    p.uint(block as u32);
    p.uint(3);
    p.uint(0);
    p
}

fn blocks(edits: &Edits, sy: i32) -> [i32; 4096] {
    let mut blocks = [AIR; 4096];
    if sy == 0 {
        for column in blocks.as_chunks_mut::<16>().0 {
            column[..4].copy_from_slice(&[BEDROCK, DIRT, DIRT, GRASS_BLOCK]);
        }
    }
    if let Some(changes) = edits.get(&sy) {
        for &(i, block) in changes.iter() {
            blocks[usize::from(i)] = block;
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
    p.raw(&[8, 1]);
    write_palette(p, blocks, network)
}
fn write_palette(p: &mut Packet, blocks: &[i32; 4096], network: bool) -> Vec<i32> {
    let mut palette = Vec::new();
    let mut map = HashMap::new();
    let mut values = [0u16; 4096];
    for (n, &id) in blocks.iter().enumerate() {
        if n > 0 && id == blocks[n - 1] {
            values[n] = values[n - 1];
            continue;
        }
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
    p.raw(&[((bits << 1) as u8) | network as u8]);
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
    fn rapid_break_and_replace_keep_the_original_material() -> anyhow::Result<()> {
        let terrain = Terrain::default();
        let mut rx = terrain.subscribe();
        let pos = [-3, 3, 0];
        assert!(terrain.change(pos, GRASS_BLOCK, AIR));
        assert!(!terrain.change(pos, GRASS_BLOCK, AIR));
        assert!(terrain.change(pos, AIR, DIRT));
        let mut packets = vec![];
        while let Ok(change) = rx.try_recv() {
            change.append(&mut packets);
        }
        assert_eq!(packets.len(), 3);
        assert_eq!(packets[0].0, block_update(pos, AIR).0);
        let mut r = crate::bedrock::wire::Reader(&packets[1].0);
        assert_eq!((r.uint()?, r.int()?), (0x19, 2001));
        assert_eq!([r.float()?, r.float()?, r.float()?], [-2.5, 3.5, 0.5]);
        assert_eq!(r.int()?, GRASS_BLOCK);
        r.end()?;
        assert_eq!(packets[2].0, block_update(pos, DIRT).0);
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
            assert_eq!(updates.try_recv()?.pos, pos);
            assert_eq!(terrain.get(pos), 123);
            assert!(!terrain.change(pos, old, 321));
            assert_ne!(terrain.chunk(-2, -1).0, initial.0);
            assert_eq!(terrain.get([-16, pos[1], -1]), old);
            assert!(terrain.change(pos, 123, old));
            assert_eq!(updates.try_recv()?.pos, pos);
            assert_eq!(terrain.chunk(-2, -1).0, initial.0);
        }
        assert!(terrain.chunks.lock().unwrap().is_empty());
        assert!(!terrain.change([0, 320, 0], AIR, DIRT));
        Ok(())
    }
}

#[cfg(test)]
mod compact_tests {
    use super::*;
    #[test]
    fn compact_preserves_edits_and_live_snapshots() {
        let world = Terrain::default();
        for i in (0..4096).rev() {
            let p = [i >> 8, -64 + (i & 15), (i >> 4) & 15];
            assert!(world.change(p, AIR, DIRT));
        }
        let snapshot = world.chunks.lock().unwrap()[&(0, 0)].clone();
        for i in 1..4096 {
            let p = [i >> 8, -64 + (i & 15), (i >> 4) & 15];
            assert!(world.change(p, DIRT, AIR));
        }
        assert_eq!(blocks(&snapshot, -4), [DIRT; 4096]);
        let packet = world.chunk(0, 0);
        let before = world.counts();
        let (count, bytes) = world.compact();
        assert_eq!(count, 1);
        assert_eq!(world.counts().reserved_bytes + bytes, before.reserved_bytes);
        assert_eq!(world.counts().changes, 1);
        assert_eq!(world.counts().dirty_chunks, 1);
        assert_eq!(packet.0, world.chunk(0, 0).0);
        assert_eq!(world.compact(), (0, 0));
        assert!(world.change([0, -64, 0], DIRT, AIR));
        assert_eq!(world.counts().chunks, 0);
    }
}
