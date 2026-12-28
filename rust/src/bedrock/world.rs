//! PreSpawnPacketHandler, flat generator and overworld chunk publisher.
use super::{
    status,
    wire::{Packet, Reader},
};
use crate::{
    config::{GameMode, Settings},
    network::{ENGINE, NETWORK_VERSION},
};
use anyhow::{ensure, Result};
use std::{
    collections::{HashSet, VecDeque},
    sync::OnceLock,
};

include!("../../protocol/2259/ids.rs");
pub const BEFORE: &[u8] = include_bytes!("../../protocol/2259/before.batch");
pub const AFTER: &[u8] = include_bytes!("../../protocol/2259/after.batch");
const BLOCKS: &[u8] = include_bytes!("../../protocol/2259/blocks.bin");
const SPAWN: [i32; 3] = [0, 4, 0];
const EYE_HEIGHT: f32 = 1.62;

fn mode(settings: &Settings) -> i32 {
    match settings.mode {
        GameMode::Survival => 0,
        GameMode::Creative => 1,
        GameMode::Adventure => 2,
        GameMode::Spectator => 6,
    }
}
fn position(p: &mut Packet, coords: [i32; 3]) {
    for coord in coords {
        p.int(coord)
    }
}

fn level_settings(p: &mut Packet, s: &Settings) {
    p.raw(&(-1i64).to_le_bytes());
    p.raw(&[0; 4]); // default biome, empty biome name, overworld
    p.int(1);
    p.int(mode(s));
    p.raw(&[s.hardcore as u8]);
    p.int(2);
    position(p, SPAWN);
    p.raw(&[1, 0, 0, 0, 0]); // achievements disabled, editor settings
    p.int(0); // world time
    p.raw(&[0, 1, 0]); // education features required for education items
    p.float(0.0);
    p.float(0.0);
    p.raw(&[0, 1, 1]); // platform lock, multiplayer, LAN
    p.int(4);
    p.int(4); // public visibility
    p.raw(&[1, 1]); // commands, texture pack requirement
    p.uint(2);
    for name in ["naturalregeneration", "locatorbar"] {
        p.string(name);
        p.raw(&[0, 1, 0]);
    }
    p.raw(&[0; 5]); // no experiments
    p.raw(&[0, 0, 1]); // no bonus chest or map, member
    p.raw(&4i32.to_le_bytes());
    p.raw(&[0; 10]); // template, pack and persona flags
    p.string(NETWORK_VERSION);
    p.raw(&[0; 8]); // no world limits
    p.raw(&[1, 0, 0, 0, 0, 0, 0, 0]); // new Nether, empty edu URI, no overrides
}

pub fn start_game(s: &Settings, actor: u32) -> Packet {
    let mut p = Packet::new(0x0b);
    p.int(actor as i32);
    p.uint(actor);
    p.int(mode(s));
    for f in [0.5, SPAWN[1] as f32 + EYE_HEIGHT, 0.5, 0.0, 0.0] {
        p.float(f)
    }
    level_settings(&mut p, s);
    p.string("");
    p.string(&s.motd);
    p.string("");
    p.raw(&[0, 0, 1]); // trial, rewind history, authoritative breaking
    p.raw(&[0; 8]);
    p.int(0);
    p.raw(BLOCKS);
    p.string("");
    p.raw(&[1]);
    p.string(ENGINE);
    p.raw(&[10, 0, 0]); // empty actor properties
    p.raw(&[0; 24]); // checksum and template UUID
    p.raw(&[0, 0, 1, 0]); // server chunks, numeric IDs, disable local sounds, no join info
    p.raw(&[0; 4]); // telemetry strings
    p
}

// The default Axolotl flat preset starts at Y=0. A two-bit palette packs one
// complete vertical column into each little-endian word in X/Z/Y order.
fn flat_payload() -> &'static [u8] {
    static FLAT: OnceLock<Vec<u8>> = OnceLock::new();
    FLAT.get_or_init(|| {
        let mut p = Packet::default();
        for _ in -4..0 {
            p.raw(&[8, 0]);
        }
        p.raw(&[8, 1, 5]);
        let column: u32 = 1 | (2 << 2) | (2 << 4) | (3 << 6);
        for _ in 0..256 {
            p.raw(&column.to_le_bytes())
        }
        p.int(4);
        for block in [AIR, BEDROCK, DIRT, GRASS_BLOCK] {
            p.int(block)
        }
        for _ in -4..20 {
            p.raw(&[1, 2])
        } // zero bits, one plains biome ID
        p.raw(&[0]); // border block count
        p.0
    })
}
fn chunk(x: i32, z: i32) -> Packet {
    let mut p = Packet::new(0x3a);
    p.int(x);
    p.int(z);
    p.int(0);
    p.uint(5);
    p.raw(&[0, 0, 0]); // no subchunk request limit, blob cache or hashes
    p.bytes(flat_payload());
    p.raw(&[0]);
    p
}

#[derive(Default)]
pub struct View {
    radius: i32,
    center: (i32, i32),
    sent: HashSet<(i32, i32)>,
    pending: VecDeque<(i32, i32)>,
    spawned: bool,
}
impl View {
    pub fn request(
        &mut self,
        r: &mut Reader<'_>,
        settings: &Settings,
        output: &mut Vec<Packet>,
    ) -> Result<()> {
        let radius = r.int()?.clamp(2, settings.view_distance);
        let _max_radius = r.byte()?;
        if self.radius != radius {
            self.radius = radius;
            let mut updated = Packet::new(0x46);
            updated.int(radius);
            output.push(updated);
            let (x, z) = self.center;
            output.push(self.recenter([x * 16, SPAWN[1], z * 16]));
        }
        Ok(())
    }
    fn recenter(&mut self, pos: [i32; 3]) -> Packet {
        let (cx, cz) = (pos[0] >> 4, pos[2] >> 4);
        self.center = (cx, cz);
        let radius = self.radius;
        let inside = |x: i32, z: i32| x * x + z * z <= radius * radius;
        self.sent.retain(|&(x, z)| inside(x - cx, z - cz));
        let mut needed = Vec::new();
        for x in -radius..=radius {
            for z in -radius..=radius {
                let coords = (cx + x, cz + z);
                if inside(x, z) && !self.sent.contains(&coords) {
                    needed.push((x * x + z * z, coords))
                }
            }
        }
        needed.sort_unstable();
        self.pending = needed.into_iter().map(|(_, coords)| coords).collect();
        let mut p = Packet::new(0x79);
        position(&mut p, pos);
        p.uint(radius as u32 * 16);
        p.raw(&[0; 4]);
        p
    }
    pub fn movement(&mut self, mut r: Reader<'_>, out: &mut Vec<Packet>) -> Result<()> {
        let (_pitch, _yaw) = (r.float()?, r.float()?);
        let [x, y, z] = [r.float()?, r.float()? - EYE_HEIGHT, r.float()?];
        ensure!(
            x.abs() <= 30_000_000.0 && z.abs() <= 30_000_000.0 && y.abs() <= 4096.0,
            "outside world"
        );
        let pos = [x.floor() as i32, y.floor() as i32, z.floor() as i32];
        let next = (pos[0] >> 4, pos[2] >> 4);
        if next != self.center && self.sent.contains(&next) {
            out.push(self.recenter(pos));
        }
        Ok(())
    }
    pub fn tick(&mut self) -> Vec<Packet> {
        let mut packets = Vec::new();
        for _ in 0..4 {
            let Some((x, z)) = self.pending.pop_front() else {
                break;
            };
            self.sent.insert((x, z));
            packets.push(chunk(x, z));
        }
        if !self.spawned && self.radius > 0 {
            let threshold = (std::f64::consts::PI * f64::from(self.radius.min(4).pow(2))) as usize;
            if self.sent.len() >= threshold || self.pending.is_empty() {
                self.spawned = true;
                packets.push(status(3));
            }
        }
        packets
    }
    pub fn spawned(&self) -> bool {
        self.spawned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::wire;
    #[test]
    fn pinned_registry_packets() -> Result<()> {
        for (batch, ids) in [
            (BEFORE, vec![0x139, 0x151]),
            (AFTER, vec![0xa2, 0x77, 0x7a]),
        ] {
            let data = wire::decode(batch)?;
            assert_eq!(
                wire::split(&data)?.iter().map(|p| p.0).collect::<Vec<_>>(),
                ids
            );
        }
        assert_eq!(Reader(BLOCKS).uint()?, 125);
        Ok(())
    }
    #[test]
    fn flat_column_palette_and_biomes() -> Result<()> {
        let mut r = Reader(flat_payload());
        assert_eq!(r.take(8)?, [8, 0].repeat(4));
        assert_eq!(r.take(3)?, [8, 1, 5]);
        for _ in 0..256 {
            assert_eq!(r.take(4)?, [233, 0, 0, 0])
        }
        assert_eq!(r.int()?, 4);
        for id in [AIR, BEDROCK, DIRT, GRASS_BLOCK] {
            assert_eq!(r.int()?, id)
        }
        assert_eq!(r.take(48)?, [1, 2].repeat(24));
        assert_eq!(r.byte()?, 0);
        r.end()
    }
    #[test]
    fn incremental_view() {
        let mut v = View {
            radius: 2,
            ..Default::default()
        };
        v.recenter(SPAWN);
        assert_eq!(v.pending.len(), 13);
        assert_eq!(v.tick().len(), 4);
        v.tick();
        assert_eq!(v.tick().last().unwrap().0, [2, 0, 0, 0, 3]);
        assert_eq!(v.tick().len(), 1);
        assert!(v.tick().is_empty());
        v.recenter([-1, 4, 0]);
        assert_eq!(v.center, (-1, 0));
        assert_eq!(v.pending.len(), 5);
    }
}
