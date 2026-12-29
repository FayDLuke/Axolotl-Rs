//! Decode both standalone and PlayerAuthInput interactions before changing state.
use super::{
    inventory::Request,
    terrain::Pos,
    wire::{Packet, Reader},
    world::AIR,
    Pose, Session,
};
use crate::config::GameMode;
use anyhow::{ensure, Result};

fn position(r: &mut Reader<'_>) -> Result<Pos> {
    Ok([r.int()?, r.int()?, r.int()?])
}
fn floats(r: &mut Reader<'_>, n: usize) -> Result<()> {
    for _ in 0..n {
        r.float()?;
    }
    Ok(())
}
fn wrapper(r: &mut Reader<'_>) -> Result<i16> {
    let id = i16::from_le_bytes(r.take(2)?.try_into()?);
    r.take(2)?;
    r.uint()?;
    if r.flag()? {
        r.int()?;
    }
    r.uint()?;
    r.bytes()?;
    Ok(id)
}
fn header(r: &mut Reader<'_>) -> Result<()> {
    r.int()?;
    if r.flag()? {
        let count = r.uint()?;
        ensure!(count <= 100, "too many predicted containers");
        for _ in 0..count {
            r.byte()?;
            r.bytes()?;
        }
    }
    Ok(())
}

struct Placement {
    pos: Pos,
    face: u8,
    slot: i32,
    item: i16,
}
fn use_item(r: &mut Reader<'_>) -> Result<Option<Placement>> {
    let actions = r.uint()?;
    ensure!(actions <= 100, "too many predicted changes");
    // Predictions are not inventory mutations.
    for _ in 0..actions {
        r.uint()?;
        if r.flag()? {
            r.byte()?;
        }
        if r.flag()? {
            r.uint()?;
        }
        r.uint()?;
        wrapper(r)?;
        wrapper(r)?;
    }
    let action = r.int()?;
    ensure!(r.byte()? <= 2, "invalid trigger");
    let pos = position(r)?;
    let face = r.byte()?;
    let slot = r.int()?;
    let main = r.byte()? == 0;
    let item = wrapper(r)?;
    floats(r, 6)?;
    r.uint()?;
    r.flag()?;
    r.byte()?;
    Ok((action == 0 && main && face < 6).then_some(Placement {
        pos,
        face,
        slot,
        item,
    }))
}

struct Input {
    pose: Pose,
    placement: Option<Placement>,
    request: Option<Request>,
    breaks: Vec<Pos>,
}
impl Input {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let pose = Pose::read(r)?;
        r.uint()?;
        r.uint()?;
        r.int()?;
        floats(r, 2)?;
        r.ulong()?;
        floats(r, 3)?;
        let placement = if r.flag()? {
            header(r)?;
            use_item(r)?
        } else {
            None
        };
        let request = if r.flag()? {
            Some(Request::read(r)?)
        } else {
            None
        };
        let mut breaks = Vec::new();
        if r.flag()? {
            let count = r.uint()?;
            ensure!(count <= 100, "too many block actions");
            for _ in 0..count {
                let action = r.int()?;
                ensure!(
                    matches!(action, 0..=2 | 18 | 26 | 27),
                    "invalid block action"
                );
                let pos = position(r)?;
                let face = r.int()?;
                if action == 26 && (0..6).contains(&face) {
                    breaks.push(pos)
                }
            }
        }
        let vehicle = r.flag()?;
        if vehicle {
            floats(r, 2)?
        }
        ensure!(vehicle == r.flag()?, "incomplete vehicle data");
        if vehicle {
            r.ulong()?;
        }
        floats(r, 7)?;
        r.end()?;
        Ok(Self {
            pose,
            placement,
            request,
            breaks,
        })
    }
}

impl Session<'_> {
    fn creative(&self) -> bool {
        self.mode() == GameMode::Creative
    }
    fn can_reach(&self, pos: Pos) -> bool {
        if !(-64..320).contains(&pos[1]) || !self.view.contains(pos) {
            return false;
        }
        let players = self.game.players.lock().unwrap();
        let actor = &players[&self.player.as_ref().unwrap().uuid];
        actor.pose.reaches(
            pos,
            if actor.mode == GameMode::Creative {
                13.0
            } else {
                7.0
            },
        )
    }
    fn place(&mut self, placement: Placement, out: &mut Vec<Packet>) {
        let Placement {
            pos,
            face,
            slot,
            item,
        } = placement;
        if !self.can_reach(pos) || self.edits >= 32 {
            return;
        }
        self.edits += 1;
        let mut target = pos;
        let axis = [1, 1, 2, 2, 0, 0][face as usize];
        target[axis] += if face & 1 == 0 { -1 } else { 1 };
        if !self.view.contains(target) || !(-64..320).contains(&target[1]) {
            return;
        }
        let terrain = &self.game.terrain;
        let mut players = self.game.players.lock().unwrap();
        let occupied = players
            .values()
            .any(|s| s.active && s.mode != GameMode::Spectator && s.pose.intersects(target));
        let player = players
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap();
        let hand = player.inventory.hand();
        let block = hand.placement(slot, item);
        if matches!(player.mode, GameMode::Creative | GameMode::Survival)
            && !occupied
            && terrain.get(pos) != AIR
            && block.is_some_and(|block| terrain.change(target, AIR, block))
        {
            if player.mode == GameMode::Survival {
                let inventory = std::sync::Arc::make_mut(&mut player.inventory);
                inventory.consume_held();
                out.push(inventory.slot_packet(hand.slot as usize));
            }
            return;
        }
        out.push(terrain.update(target));
        if player.mode == GameMode::Survival {
            out.push(player.inventory.slot_packet(hand.slot as usize));
        }
    }
    fn destroy(&mut self, pos: Pos, out: &mut Vec<Packet>) {
        if !self.can_reach(pos) || self.edits >= 32 {
            return;
        }
        self.edits += 1;
        let terrain = &self.game.terrain;
        if !self.creative() || !terrain.change(pos, terrain.get(pos), AIR) {
            out.push(terrain.update(pos));
        }
    }
    pub(super) fn transaction(&mut self, r: &mut Reader<'_>, out: &mut Vec<Packet>) -> Result<()> {
        header(r)?;
        if r.uint()? != 2 {
            // Other transaction types have their own payloads.
            r.take(r.0.len())?;
            return Ok(());
        }
        let placement = use_item(r)?;
        r.end()?;
        if let Some(placement) = placement {
            self.place(placement, out)
        }
        Ok(())
    }
    pub(super) fn action(&mut self, r: &mut Reader<'_>, out: &mut Vec<Packet>) -> Result<()> {
        ensure!(r.uint()? == self.actor, "wrong actor");
        let action = r.int()?;
        let pos = position(r)?;
        position(r)?;
        let face = r.int()?;
        r.end()?;
        if action == 26 && (0..6).contains(&face) {
            self.destroy(pos, out)
        }
        Ok(())
    }
    pub(super) fn input(&mut self, r: &mut Reader<'_>, out: &mut Vec<Packet>) -> Result<()> {
        let input = Input::read(r)?;
        let pos = input.pose.block();
        let uuid = self.player.as_ref().unwrap().uuid;
        if self.view.contains(pos) {
            self.game
                .players
                .lock()
                .unwrap()
                .get_mut(&uuid)
                .unwrap()
                .pose = input.pose;
            self.view.movement(pos, out);
        }
        if let Some(placement) = input.placement {
            self.place(placement, out)
        }
        if let Some(request) = input.request {
            out.push(
                self.edit_inventory(|inv, mode| inv.embedded(request, mode == GameMode::Creative)),
            );
        }
        for pos in input.breaks {
            self.destroy(pos, out)
        }
        Ok(())
    }
}
