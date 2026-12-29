//! Server-side block breaking for the flat world and mapped basic building blocks.
use super::{
    inventory::Item,
    wire::Packet,
    world::{self, View},
    Pos, Pose, Session, Slot, Terrain,
};
use crate::config::GameMode;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) struct Mining {
    pos: Pos,
    original: i32,
    product: Option<Item>,
    ticks: u16,
    // In fifths of a normal tick, so airborne players progress at 1/5 speed.
    progress: u16,
    grounded: bool,
}
impl Mining {
    fn start(pos: Pos, original: i32, pose: Pose, terrain: &Terrain) -> Option<Self> {
        // BlockBreakInfo hardness * 20 ticks * 1.5 when harvestable, * 5 otherwise.
        let (ticks, product) = match original {
            world::GRASS_BLOCK => (18, Some(Item::by_name("dirt")?)),
            world::DIRT => (15, Some(Item::by_name("dirt")?)),
            _ => {
                let (item, name) = Item::by_block(original)?;
                match name {
                    "stone" | "andesite" | "granite" | "diorite" => (150, None),
                    "cobblestone" | "smooth_stone" => (200, None),
                    "sand" | "red_sand" | "soul_sand" => (15, Some(item)),
                    _ if name.ends_with("_planks") || name.ends_with("_log") => (60, Some(item)),
                    _ => return None,
                }
            }
        };
        Some(Self {
            pos,
            original,
            product,
            ticks,
            progress: 0,
            grounded: on_ground(pose, terrain),
        })
    }
    fn complete(&self) -> bool {
        self.progress >= self.ticks * 5
    }
    fn speed(&self) -> i32 {
        65535 / (i32::from(self.ticks) * if self.grounded { 1 } else { 5 })
    }
}
pub(super) fn on_ground(pose: Pose, terrain: &Terrain) -> bool {
    let [x, y, z] = pose.position;
    terrain.get([
        x.floor() as i32,
        (y - world::EYE_HEIGHT - 0.01).floor() as i32,
        z.floor() as i32,
    ]) != world::AIR
}
impl Slot {
    pub(super) fn advance_mining(&mut self, terrain: &Terrain) {
        if let Some(m) = &mut self.mining {
            if !self.active
                || self.dead
                || self.mode != GameMode::Survival
                || !self.pose.reaches(m.pos, 7.0)
                || terrain.get(m.pos) != m.original
                || m.progress > m.ticks * 5 + 200
            {
                self.mining = None;
                return;
            }
            m.grounded = on_ground(self.pose, terrain);
            m.progress += if m.grounded { 5 } else { 1 };
        }
    }
}
impl Session<'_> {
    pub(super) fn block_action(&mut self, action: i32, pos: Pos, face: i32, out: &mut Vec<Packet>) {
        let uuid = self.player.as_ref().unwrap().uuid;
        if matches!(action, 1 | 2) {
            let mut players = self.game.players.lock().unwrap();
            let player = players.get_mut(&uuid).unwrap();
            if player.mining.is_some_and(|m| m.pos == pos) {
                player.mining = None
            }
            return;
        }
        if !matches!(action, 0 | 26 | 27)
            || !(0..6).contains(&face)
            || self.edits >= 32
            || !self.can_reach(pos)
        {
            return;
        }
        self.edits += 1;
        let mut players = self.game.players.lock().unwrap();
        let slot = players.get_mut(&uuid).unwrap();
        if slot.dead {
            return;
        }
        let terrain = &self.game.terrain;
        let block = terrain.get(pos);
        if action != 26 {
            if slot.mode == GameMode::Survival
                && !slot
                    .mining
                    .is_some_and(|m| m.pos == pos && m.original == block)
            {
                slot.mining = Mining::start(pos, block, slot.pose, terrain);
            }
            return;
        }
        let changed = match slot.mode {
            GameMode::Creative => terrain.change(pos, block, world::AIR),
            GameMode::Survival => slot.mining.take().is_some_and(|m| {
                m.pos == pos
                    && m.complete()
                    && m.original == block
                    && self.game.harvest(pos, block, m.product)
            }),
            _ => false,
        };
        if changed && slot.finite() {
            slot.vitals.exhaust(0.005);
        }
        if !changed {
            out.push(terrain.update(pos))
        }
    }
}

fn event(id: i32, pos: Pos, speed: i32) -> Packet {
    let mut p = Packet::new(0x19);
    p.int(id);
    for n in pos {
        p.float(n as f32)
    }
    p.int(speed);
    p
}

#[derive(Default)]
pub(super) struct Cracks(HashMap<Pos, i32>);
impl Cracks {
    pub fn update(&mut self, slots: &[Slot], view: &View, out: &mut Vec<Packet>) {
        let mut next = HashMap::<Pos, i32>::new();
        for slot in slots {
            if let Some(m) = slot
                .mining
                .filter(|m| !m.complete() && view.contains(m.pos))
            {
                let speed = next.entry(m.pos).or_default();
                *speed = (*speed).max(m.speed());
            }
        }
        for &pos in self.0.keys() {
            if !next.contains_key(&pos) && view.contains(pos) {
                out.push(event(3601, pos, 0))
            }
        }
        for (&pos, &speed) in &next {
            match self.0.get(&pos) {
                None => out.push(event(3600, pos, speed)),
                Some(old) if *old != speed => out.push(event(3602, pos, speed)),
                _ => {}
            }
        }
        self.0 = next;
    }
}
