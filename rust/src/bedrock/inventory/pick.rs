//! Player::pickBlock and equipOrAddPickedItem for catalog blocks without tile data.
use super::{Inventory, Item, Stack, MAIN};
use crate::bedrock::{
    wire::{Packet, Reader},
    Session,
};
use anyhow::{Context, Result};
use std::sync::Arc;

impl Inventory {
    fn pick(&mut self, item: Item, finite: bool, actor: u32, out: &mut Vec<Packet>) -> Result<()> {
        // The cursor, armour, offhand and crafting grid aren't main inventory.
        let main = &self.slots[..MAIN];
        let existing = main
            .iter()
            .position(|s| s.count > 0 && s.item.block == item.block);
        let held = usize::from(self.selected);
        let destination = match existing {
            Some(i) => i,
            None if finite => return Ok(()),
            None => main.iter().position(|s| s.count == 0).unwrap_or(held),
        };
        let picked = existing.map_or_else(|| Stack::loose(item, 1), |i| self.slots[i]);
        let target = if destination < 9 { destination } else { held };
        let mut changes = Vec::with_capacity(2);
        if destination >= 9 {
            changes.push((destination, self.slots[held]));
        }
        if existing.is_none() || destination >= 9 {
            changes.push((target, picked));
        }
        // Allocate fresh stack IDs before committing either half of a swap.
        let mut next_id = self.next_id;
        for (_, stack) in &mut changes {
            stack.request = 0;
            if stack.count != 0 {
                stack.id = next_id;
                next_id = next_id.checked_add(1).context("stack ID limit")?;
            }
        }
        self.next_id = next_id;
        for (index, stack) in changes {
            self.slots[index] = stack;
            out.push(self.slot_packet(index));
        }
        if held != target {
            self.selected = target as u8;
            out.push(self.hand().equipment(actor));
        }
        Ok(())
    }
}

impl Session<'_> {
    pub(in crate::bedrock) fn pick_block(
        &mut self,
        r: &mut Reader<'_>,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        let pos = [r.int()?, r.int()?, r.int()?];
        let _include_tile_data = r.flag()?;
        let _client_slot = r.byte()?;
        r.end()?;
        if self.edits >= 32 || !self.can_reach(pos) {
            return Ok(());
        }
        self.edits += 1;
        let mut players = self.game.players.lock().unwrap();
        let slot = players
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap();
        if slot.dead {
            return Ok(());
        }
        let Some((item, _)) = Item::by_block(self.game.terrain.get(pos)) else {
            return Ok(());
        };
        let previous = slot.inventory.hand();
        let finite = slot.finite();
        Arc::make_mut(&mut slot.inventory).pick(item, finite, self.actor, out)?;
        if slot.inventory.hand() != previous {
            slot.eating = None;
            slot.cancel_mining();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{
        inventory::Change,
        world::{DIRT, GRASS_BLOCK},
    };

    #[test]
    fn pick_backpack_swap_preserves_stacks_and_is_atomic() -> Result<()> {
        let dirt = Item::by_block(DIRT).unwrap().0;
        let grass = Item::by_block(GRASS_BLOCK).unwrap().0;
        let mut inv = Inventory::default();
        inv.apply_command(Change::Give(dirt, 64 * 9)).unwrap();
        inv.apply_command(Change::Give(grass, 17)).unwrap();
        inv.selected = 3;
        let mut out = vec![];
        let before = inv.slots;
        let next = inv.next_id;
        inv.next_id = i32::MAX - 1;
        assert!(inv.pick(grass, true, 1, &mut out).is_err());
        assert_eq!(before, inv.slots);
        assert!(out.is_empty());
        inv.next_id = next;
        inv.pick(grass, true, 1, &mut out)?;
        assert_eq!(inv.selected, 3);
        assert_eq!((inv.slots[3].item, inv.slots[3].count), (grass, 17));
        assert_eq!((inv.slots[9].item, inv.slots[9].count), (dirt, 64));
        assert_eq!((inv.slots[3].id, inv.slots[9].id), (next + 1, next));
        assert_eq!(out.len(), 2);
        Ok(())
    }

    #[test]
    fn pick_creative_prefers_empty_slot_then_replaces_hand() -> Result<()> {
        let dirt = Item::by_block(DIRT).unwrap().0;
        let grass = Item::by_block(GRASS_BLOCK).unwrap().0;
        for count in [8, 9, 36] {
            let mut inv = Inventory::default();
            inv.apply_command(Change::Give(dirt, 64 * count)).unwrap();
            let mut out = vec![];
            inv.pick(grass, false, 1, &mut out)?;
            assert_eq!(inv.selected, if count == 8 { 8 } else { 0 });
            assert_eq!((inv.hand().stack.item, inv.hand().stack.count), (grass, 1));
            if count == 9 {
                assert_eq!(inv.slots[9].count, 64);
            }
            let next = inv.next_id;
            out.clear();
            inv.pick(grass, false, 1, &mut out)?;
            assert_eq!(inv.next_id, next);
            assert!(out.is_empty());
        }
        Ok(())
    }
}
