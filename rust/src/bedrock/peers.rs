//! Per-viewer player list and entity visibility. Keep skins shared between viewers.
use super::{
    auth::Player,
    player,
    wire::{Packet, Reader},
    world::{self, View},
    Slot,
};
use crate::config::GameMode;
use anyhow::{ensure, Result};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub(super) position: [f32; 3],
    pub(super) rotation: [f32; 3],
}
impl Default for Pose {
    fn default() -> Self {
        Self {
            position: world::spawn_position(),
            rotation: [0.0; 3],
        }
    }
}
impl Pose {
    pub fn read(r: &mut Reader<'_>) -> Result<(Self, [f32; 2])> {
        let pitch = r.float()?;
        let yaw = r.float()?;
        let position = [r.float()?, r.float()?, r.float()?];
        let [x, y, z] = position;
        ensure!(
            x.abs() <= 30_000_000.0 && z.abs() <= 30_000_000.0 && y.abs() <= 4096.0,
            "outside world"
        );
        let movement = [r.float()?.clamp(-1., 1.), r.float()?.clamp(-1., 1.)];
        let head = r.float()?;
        Ok((
            Self {
                position,
                rotation: [pitch % 360.0, yaw % 360.0, head % 360.0],
            },
            movement,
        ))
    }
    pub fn reaches(&self, pos: [i32; 3], distance: f64) -> bool {
        self.position
            .into_iter()
            .zip(pos)
            .map(|(p, b)| (f64::from(p) - (f64::from(b) + 0.5)).powi(2))
            .sum::<f64>()
            <= distance * distance
    }
    pub fn intersects(&self, [x, y, z]: [i32; 3], height: f32) -> bool {
        let [px, py, pz] = self.position;
        let feet = py - world::EYE_HEIGHT;
        (px - x as f32 - 0.5).abs() < 0.8
            && (pz - z as f32 - 0.5).abs() < 0.8
            && feet + height > y as f32
            && feet < (y + 1) as f32 - 0.001
    }
    pub(super) fn feet(self) -> [f32; 3] {
        let [x, y, z] = self.position;
        [x, y - world::EYE_HEIGHT, z]
    }
    pub fn block(&self) -> [i32; 3] {
        let [x, y, z] = self.position;
        [
            x.floor() as i32,
            (y - world::EYE_HEIGHT).floor() as i32,
            z.floor() as i32,
        ]
    }
    fn write(&self, p: &mut Packet, with_motion: bool) {
        for value in self.position {
            p.float(value)
        }
        if with_motion {
            p.raw(&[0; 12]);
        }
        for value in self.rotation {
            p.float(value)
        }
    }
    pub(super) fn movement(&self, actor: u32, teleport: bool, vehicle: Option<u32>) -> Packet {
        let mut p = Packet::new(0x13);
        p.uint(actor);
        self.write(&mut p, false);
        p.raw(&[if teleport { 2 } else { 0 }, (self.block()[1] == 4) as u8]);
        p.uint(vehicle.unwrap_or(0));
        p.raw(&[teleport as u8]);
        if teleport {
            p.raw(&[0; 8]); // unknown cause, no source actor
        }
        p.uint(0); // tick
        p
    }
}

pub(super) fn uuid(p: &mut Packet, id: Uuid) {
    for bytes in id.as_bytes().as_chunks::<8>().0 {
        p.0.extend(bytes.iter().rev());
    }
}

fn addition(actor: u32, player: &Player) -> Packet {
    let mut p = Packet::new(0x3f);
    p.raw(&[1, 1, 0]); // one entry, add, inner type
    uuid(&mut p, player.uuid);
    p.int(actor as i32);
    p.string(&player.name);
    p.string(&player.xuid);
    p.raw(&[0, 0]);
    p.raw(&(-1i32).to_le_bytes());
    p.raw(&player.skin);
    p.raw(&[0; 3]);
    p.raw(&[255; 4]);
    p
}

fn removal(id: Uuid) -> Packet {
    let mut p = Packet::new(0x3f);
    p.raw(&[1, 0, 1]);
    uuid(&mut p, id);
    p
}

fn spawn(slot: &Slot, op: bool) -> Packet {
    let mode = &slot.mode;
    let mut p = Packet::new(0x0c);
    uuid(&mut p, slot.player.uuid);
    p.string(&slot.player.name);
    p.uint(slot.actor);
    p.string("");
    slot.pose.write(&mut p, true);
    slot.inventory.hand().stack.write(&mut p);
    p.int(world::mode(mode));
    p.raw(&[1, 4, 4, 4]); // one name tag, string metadata with matching inner type
    p.string(&slot.player.name);
    p.raw(&[0, 0]); // integer and float properties
    player::write_abilities(&mut p, slot.actor, mode, op, slot.movement.creative_flight);
    p.raw(&[0, 0, 0]); // links, passenger data, device ID
    p.raw(&(-1i32).to_le_bytes());
    p
}
fn despawn(actor: u32) -> Packet {
    let mut p = Packet::new(0x0e);
    p.int(actor as i32);
    p
}

struct Visible {
    pose: Pose,
    inventory: std::sync::Arc<super::Inventory>,
    mode: GameMode,
    teleport_id: u64,
    totems: u64,
    emote: u64,
}
#[derive(Default)]
pub struct Peers {
    listed: HashMap<u32, (Uuid, u64)>,
    next_skin: usize,
    dead: HashSet<u32>,
    flags: HashMap<u32, player::Flags>,
    hits: HashMap<u32, u64>,
    swings: HashMap<u32, u64>,
    visible: HashMap<u32, Visible>,
}
impl Peers {
    pub(super) fn list_self(&mut self, actor: u32, player: &Player, output: &mut Vec<Packet>) {
        if let std::collections::hash_map::Entry::Vacant(entry) = self.listed.entry(actor) {
            output.push(addition(actor, player));
            entry.insert((player.uuid, 0));
        }
    }

    pub fn update(
        &mut self,
        slots: &[Slot],
        viewer: u32,
        view: &View,
        ops: &HashSet<String>,
        output: &mut Vec<Packet>,
    ) {
        let active: HashSet<_> = slots.iter().map(|s| s.actor).collect();
        self.listed.retain(|actor, (id, _)| {
            if active.contains(actor) {
                return true;
            }
            if self.visible.remove(actor).is_some() {
                output.push(despawn(*actor));
            }
            output.push(removal(*id));
            false
        });
        self.dead.retain(|actor| active.contains(actor));
        self.flags.retain(|actor, _| active.contains(actor));
        self.swings.retain(|actor, _| active.contains(actor));
        self.hits.retain(|actor, _| active.contains(actor));
        // Rotate the first player considered, so frequent changes by two
        // senders cannot indefinitely postpone the rest of the player list.
        let start = self.next_skin.min(slots.len().saturating_sub(1));
        let mut additions = 0;
        for index in (start..slots.len()).chain(0..start) {
            let slot = &slots[index];
            let actor = slot.actor;
            // Additions and skin changes both include large image data. Bound
            // the combined work and keep the latest revision for slower peers.
            match self.listed.entry(actor) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    if additions >= 2 {
                        continue;
                    }
                    output.push(addition(actor, &slot.player));
                    e.insert((slot.player.uuid, slot.skin_revision));
                    additions += 1;
                    self.next_skin = (index + 1) % slots.len();
                }
                std::collections::hash_map::Entry::Occupied(mut e)
                    if additions < 2 && e.get().1 != slot.skin_revision =>
                {
                    output.push(super::skin::update(&slot.player));
                    e.get_mut().1 = slot.skin_revision;
                    additions += 1;
                    self.next_skin = (index + 1) % slots.len();
                }
                _ => {}
            }
            if viewer == actor {
                continue;
            }
            if slot.mode == GameMode::Spectator || !view.contains(slot.pose.block()) {
                self.dead.remove(&actor);
                self.flags.remove(&actor);
                self.hits.remove(&actor);
                self.swings.remove(&actor);
                if self.visible.remove(&actor).is_some() {
                    output.push(despawn(actor));
                }
                continue;
            }
            if self
                .swings
                .insert(actor, slot.swings)
                .is_some_and(|v| v != slot.swings)
            {
                output.push(super::combat::swing(actor));
            }
            if self
                .hits
                .insert(actor, slot.damage.hits)
                .is_some_and(|n| n != slot.damage.hits)
                && !slot.dead
            {
                output.push(player::hurt(actor));
            }
            if slot.dead {
                if self.visible.contains_key(&actor) && self.dead.insert(actor) {
                    let flags = slot.flags();
                    self.flags.insert(actor, flags);
                    output.push(player::metadata(actor, false, flags, slot.last_death));
                    output.push(super::death::animation(actor, true));
                }
                continue;
            }
            let respawn = self.dead.remove(&actor);
            if respawn {
                output.push(super::death::animation(actor, false));
            }
            match self.visible.insert(
                actor,
                Visible {
                    pose: slot.pose,
                    inventory: slot.inventory.clone(),
                    mode: slot.mode,
                    teleport_id: slot.teleport_id,
                    totems: slot.damage.totems,
                    emote: slot.emote.revision,
                },
            ) {
                None => {
                    output.push(spawn(
                        slot,
                        ops.contains(&slot.player.name.to_ascii_lowercase()),
                    ));
                    slot.inventory
                        .worn()
                        .sync(Default::default(), actor, output);
                }
                Some(Visible {
                    pose,
                    inventory,
                    mode,
                    teleport_id,
                    totems,
                    emote,
                }) => {
                    if emote != slot.emote.revision && slot.emote.cooldown > 0 {
                        output.push(slot.emote.packet(actor));
                    }
                    if totems != slot.damage.totems {
                        player::totem(actor, slot.pose, output);
                    }
                    if !std::sync::Arc::ptr_eq(&inventory, &slot.inventory) {
                        slot.inventory.worn().sync(inventory.worn(), actor, output);
                        if inventory.hand() != slot.inventory.hand() {
                            output.push(slot.inventory.hand().equipment(actor));
                        }
                    }
                    if mode != slot.mode {
                        let mut update = Packet::new(0x97);
                        update.int(world::mode(&slot.mode));
                        update.int(actor as i32);
                        update.uint(0);
                        output.push(update);
                    }
                    if pose != slot.pose || slot.teleport_id != teleport_id {
                        output.push(slot.pose.movement(
                            actor,
                            slot.teleport_id != teleport_id,
                            slot.movement.vehicle,
                        ));
                    }
                }
            }
            let flags = slot.flags();
            let previous = self.flags.insert(actor, flags);
            let death = if respawn || previous.is_none() {
                slot.last_death
            } else {
                None
            };
            if previous.unwrap_or_default() != flags || death.is_some() {
                output.push(player::metadata(actor, false, flags, death));
            }
        }
    }
}
