//! Decode both standalone and PlayerAuthInput interactions before changing state.
use super::{
    inventory::Request,
    movement::InputFlags,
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
fn wrapper(r: &mut Reader<'_>) -> Result<(i16, u32)> {
    let id = i16::from_le_bytes(r.take(2)?.try_into()?);
    r.take(2)?;
    let meta = r.uint()?;
    if r.flag()? {
        r.int()?;
    }
    r.uint()?;
    r.bytes()?;
    Ok((id, meta))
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
    air: bool,
    pos: Pos,
    face: u8,
    hit_y: f32,
    slot: i32,
    item: i16,
    meta: u32,
}
fn predicted_changes(r: &mut Reader<'_>) -> Result<()> {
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
    Ok(())
}
fn use_item(r: &mut Reader<'_>) -> Result<Option<Placement>> {
    predicted_changes(r)?;
    let action = r.int()?;
    ensure!(r.byte()? <= 2, "invalid trigger");
    let pos = position(r)?;
    let face = r.byte()?;
    let slot = r.int()?;
    let main = r.byte()? == 0;
    let (item, meta) = wrapper(r)?;
    floats(r, 4)?;
    let hit_y = r.float()?;
    r.float()?;
    r.uint()?;
    r.flag()?;
    r.byte()?;
    Ok(
        (main && ((action == 0 && face < 6) || action == 1)).then_some(Placement {
            air: action == 1,
            pos,
            face,
            hit_y,
            slot,
            item,
            meta,
        }),
    )
}

struct Input {
    pose: Pose,
    flags: InputFlags,
    movement: [f32; 2],
    vehicle_id: Option<u64>,
    placement: Option<Placement>,
    request: Option<Request>,
    breaks: Vec<(i32, Pos, i32)>,
}
impl Input {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let (pose, movement) = Pose::read(r)?;
        let flags = InputFlags::read(r)?;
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
                breaks.push((action, pos, face));
            }
        }
        let vehicle = r.flag()?;
        if vehicle {
            floats(r, 2)?
        }
        ensure!(vehicle == r.flag()?, "incomplete vehicle data");
        let vehicle_id = if vehicle { Some(r.ulong()?) } else { None };
        floats(r, 7)?;
        r.end()?;
        Ok(Self {
            pose,
            flags,
            movement,
            vehicle_id,
            placement,
            request,
            breaks,
        })
    }
}

impl Session<'_> {
    pub(super) fn can_reach(&self, pos: Pos) -> bool {
        if !(-64..320).contains(&pos[1]) || !self.view.contains(pos) {
            return false;
        }
        let players = self.game.players.lock().unwrap();
        let actor = &players[&self.player.as_ref().unwrap().uuid];
        actor.eye_pose().reaches(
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
            air,
            pos,
            face,
            hit_y,
            slot,
            item,
            meta,
        } = placement;
        if air {
            if self.edits >= 32 {
                return;
            }
            self.edits += 1;
            let peaceful = self.game.terrain.environment.lock().unwrap().difficulty == 0;
            let mut players = self.game.players.lock().unwrap();
            let player = players
                .get_mut(&self.player.as_ref().unwrap().uuid)
                .unwrap();
            player.click_air(self.game, slot, (item, meta), peaceful, out);
            return;
        }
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
        let occupied = players.values().any(|s| {
            s.active
                && !s.dead
                && s.mode != GameMode::Spectator
                && s.pose.intersects(target, s.movement.height())
        });
        let above = [target[0], target[1] + 1, target[2]];
        let door_blocked = players.values().any(|s| {
            s.active
                && !s.dead
                && s.mode != GameMode::Spectator
                && s.pose.intersects(above, s.movement.height())
        });
        let player = players
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap();
        let hand = player.inventory.hand();
        let occupied = occupied
            || (door_blocked
                && hand
                    .stack
                    .item
                    .identifier()
                    .is_some_and(|name| name.ends_with("_door")));
        let valid_hand = !player.dead
            && player.mode != GameMode::Spectator
            && hand.stack.item.id == item
            && i32::from(hand.slot) == slot;
        if valid_hand {
            player.eating = None;
            player.swings = player.swings.wrapping_add(1);
        }
        if valid_hand && (!player.movement.sneak_pressed || hand.stack.count == 0) {
            let block = terrain.get(pos);
            if let Some(kind) = super::inventory::containers::Container::at(block) {
                if kind.accessible(terrain, pos) {
                    let inv = std::sync::Arc::make_mut(&mut player.inventory);
                    if inv
                        .open_container(pos, kind, terrain, self.actor, out)
                        .is_err()
                    {
                        player.inventory_dirty = true;
                    }
                }
                return;
            }
            if let Some(station) = super::inventory::Station::at(block) {
                if std::sync::Arc::make_mut(&mut player.inventory)
                    .open_station(pos, station, self.actor, out)
                    .is_err()
                {
                    player.inventory_dirty = true;
                }
                return;
            }
            if super::Inventory::is_workbench(block) {
                if std::sync::Arc::make_mut(&mut player.inventory)
                    .open_workbench(pos, self.actor, out)
                    .is_err()
                {
                    player.inventory_dirty = true;
                }
                return;
            }
        }
        if valid_hand
            && u32::from(hand.stack.item.meta) == meta
            && (player.use_on_block(self.game, pos, out)
                || player.activate(self.game, pos, target, face, occupied, out))
        {
            drop(players);
            self.flush_changes(out);
            return;
        }
        let block = hand
            .placement(slot, item)
            .map(|id| super::states::orient_from(id, face, hit_y, player.eye_pose(), target));
        let previous = terrain.get(target);
        if !player.dead
            && matches!(player.mode, GameMode::Creative | GameMode::Survival)
            && !occupied
            && terrain.get(pos) != AIR
            && (previous == AIR
                || (super::fluids::liquid(previous).is_some()
                    && hand.stack.packed.is_none()
                    && self.game.allow_block(player, target, previous, false)))
            && block.is_some_and(|block| {
                !self.game.animals.occupies(target, block)
                    && self.game.allow_block(player, target, block, true)
                    && match &hand.stack.packed {
                        Some(contents) => terrain.move_shulker(target, block, contents, true),
                        None => terrain.change(target, previous, block),
                    }
            })
        {
            self.game.emit(
                target.map(|v| v as f32),
                super::world_event::Kind::Sound("place"),
                hand.stack.item.block as i32,
            );
            if player.mode == GameMode::Survival || hand.stack.packed.is_some() {
                let inventory = std::sync::Arc::make_mut(&mut player.inventory);
                inventory.consume_held();
                out.push(inventory.slot_packet(hand.slot as usize));
            }
            drop(players);
            self.flush_changes(out);
            return;
        }
        out.push(terrain.update(target));
        if player.mode == GameMode::Survival {
            out.push(player.inventory.slot_packet(hand.slot as usize));
        }
    }
    fn cancel_food(&self) {
        self.game
            .players
            .lock()
            .unwrap()
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap()
            .eating = None;
    }
    pub(super) fn transaction(&mut self, r: &mut Reader<'_>, out: &mut Vec<Packet>) -> Result<()> {
        header(r)?;
        let kind = r.uint()?;
        if kind == 3 {
            predicted_changes(r)?;
            let actor = r.uint()?;
            let action = r.int()?;
            let selected = r.int()?;
            let hand = r.byte()?;
            let (item, _) = wrapper(r)?;
            floats(r, 6)?;
            r.end()?;
            if hand == 0 {
                match action {
                    1 => self.attack(actor, selected, item),
                    0 | 2 => self.use_animal(actor, selected, item, out),
                    _ => {}
                }
            }
            return Ok(());
        }
        if kind == 4 {
            predicted_changes(r)?;
            let action = r.int()?;
            let slot = r.int()?;
            let held = wrapper(r)?;
            floats(r, 3)?;
            let main = r.byte()? == 0;
            r.end()?;
            if main && action == 0 {
                let mut players = self.game.players.lock().unwrap();
                players
                    .get_mut(&self.player.as_ref().unwrap().uuid)
                    .unwrap()
                    .release_bow(self.game, slot, held);
            } else {
                self.cancel_food();
            }
            return Ok(());
        }
        if kind != 2 {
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
        self.cancel_food();
        self.block_action(action, pos, face, out);
        Ok(())
    }
    pub(super) fn input(&mut self, r: &mut Reader<'_>, out: &mut Vec<Packet>) -> Result<()> {
        let input = Input::read(r)?;
        let pos = input.pose.block();
        let uuid = self.player.as_ref().unwrap().uuid;
        {
            let mut players = self.game.players.lock().unwrap();
            let slot = players.get_mut(&uuid).unwrap();
            // Ignore frames queued before the command and those still reporting
            // the old location until the client is within a block of the target.
            if slot.dead
                || slot.teleport_id != self.sent_teleport
                || (self.awaiting_move && !input.pose.acknowledges(slot.pose))
            {
                return Ok(());
            }
            self.awaiting_move = false;
            if !self.game.terrain.populated(pos) {
                slot.teleport(slot.pose);
                return Ok(());
            }
            if self.view.contains(pos) {
                slot.apply_input(input.flags, self.game);
                if slot.movement.vehicle.is_some() {
                    slot.pose.rotation = input.pose.rotation;
                    if matches!(slot.movement.boat_seat, Some((0, _)))
                        && input.vehicle_id.is_none_or(|rid| {
                            Some(rid) == slot.movement.vehicle.map(|id| u64::from(id) << 1)
                        })
                    {
                        let [x, z] = match (input.flags.has(46), input.flags.has(47)) {
                            (true, true) => [0., 1.],
                            (true, false) => [-1., 0.],
                            (false, true) => [1., 0.],
                            _ => input.movement,
                        };
                        slot.movement.boat_input = (x, z, 5);
                    }
                } else {
                    slot.move_to(input.pose, &self.game.terrain);
                }
                let pos = slot.pose.block();
                if slot.vitals.health <= 0. {
                    if self.game.die(slot).is_err() {
                        slot.vitals.health = 1.;
                    }
                    return Ok(());
                }
                drop(players);
                self.view.movement(pos, out);
            }
        }
        if let Some(placement) = input.placement {
            self.place(placement, out)
        }
        if let Some(request) = input.request {
            out.push(self.stacks(vec![request]));
        }
        for (action, pos, face) in input.breaks {
            self.block_action(action, pos, face, out)
        }
        Ok(())
    }
}
