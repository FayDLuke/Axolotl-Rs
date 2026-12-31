//! Inventory operations used by GiveCommand, EnchantCommand and ClearCommand.
use super::{Inventory, Item, Stack, CURSOR, GRID, MAIN};
use crate::bedrock::wire::Packet;

pub enum Change {
    Give(Item, u16),
    Clear(Option<Item>, i32),
    Enchant(usize, u8),
}
impl Change {
    pub fn mutates(&self) -> bool {
        !matches!(self, Self::Clear(_, 0))
    }
    pub fn parse(cmd: &str, args: &str) -> Result<Self, &'static str> {
        let mut parts = args.split_whitespace();
        if cmd == "enchant" {
            let name = parts
                .next()
                .ok_or("Usage: /enchant <player> <enchantment> [level]")?;
            let (index, level) = super::enchant::parse(name, parts.next())?;
            if parts.next().is_some() {
                return Err("Unexpected enchantment arguments");
            }
            return Ok(Self::Enchant(index, level));
        }
        let item = parts
            .next()
            .map(|name| Item::by_name(name).ok_or("Unknown item"))
            .transpose()?;
        let value = parts.next();
        if parts.next().is_some() {
            return Err("Unexpected item arguments");
        }
        match cmd {
            "give" => {
                let item = item.ok_or("Usage: /give <player> <item> [amount]")?;
                let Some(value) = value else {
                    return Ok(Self::Give(item, u16::from(item.limit())));
                };
                let count = value
                    .parse::<u16>()
                    .ok()
                    .filter(|v| (1..=32767).contains(v))
                    .ok_or("Amount must be 1 to 32767")?;
                Ok(Self::Give(item, count))
            }
            "clear" => {
                let max = value
                    .unwrap_or("-1")
                    .parse::<i32>()
                    .ok()
                    .filter(|v| *v >= -1)
                    .ok_or("Invalid maximum")?;
                Ok(Self::Clear(item, max))
            }
            _ => Err("Unknown inventory command"),
        }
    }
}
impl Inventory {
    // Pickups and returning a cursor/grid stack must preserve the original box.
    pub(in crate::bedrock) fn collect_stack(
        &mut self,
        stack: &Stack,
    ) -> Result<(&'static str, i32), &'static str> {
        self.insert_items(stack.item, stack.count.into(), stack.packed.as_ref())
    }

    fn insert_items(
        &mut self,
        item: Item,
        count: u16,
        packed: Option<&std::sync::Arc<super::Contents>>,
    ) -> Result<(&'static str, i32), &'static str> {
        let mut remaining = count;
        // Prefer matching stacks even if there are earlier empty slots.
        for empty in [false, true] {
            for slot in &mut self.slots[..MAIN] {
                if remaining == 0 {
                    break;
                }
                if (slot.count == 0) != empty
                    || (!empty && (slot.item != item || slot.packed.is_some() || packed.is_some()))
                {
                    continue;
                }
                let added = remaining.min(u16::from(item.limit() - slot.count)) as u8;
                if added == 0 {
                    continue;
                }
                if empty {
                    slot.id = self.next_id;
                    self.next_id = self.next_id.checked_add(1).ok_or("Stack ID limit")?;
                    slot.item = item;
                    slot.packed = packed.cloned();
                }
                slot.count += added;
                slot.request = 0;
                remaining -= u16::from(added);
            }
        }
        Ok(("Gave", i32::from(count - remaining)))
    }

    pub fn apply_command(&mut self, change: Change) -> Result<(&'static str, i32), &'static str> {
        match change {
            Change::Enchant(index, level) => {
                let stack = &mut self.slots[self.selected as usize];
                if stack.count == 0 {
                    return Err("No item in hand");
                }
                let next_id = self.next_id.checked_add(1).ok_or("Stack ID limit")?;
                if !stack.item.creative_extra.is_empty() {
                    return Err("Cannot edit predefined Creative NBT");
                }
                if stack.item.equipment_name() == Some("minecraft:book") {
                    if stack.count != 1 {
                        return Err("Hold one book at a time");
                    }
                    stack.item =
                        Item::equipment("minecraft:enchanted_book").ok_or("Unknown item")?;
                }
                stack.item.levels[index] = level;
                stack.request = 0;
                stack.id = self.next_id;
                self.next_id = next_id;
                Ok(("Enchanted", i32::from(stack.count)))
            }
            Change::Give(item, count) => self.insert_items(item, count, None),
            Change::Clear(filter, maximum) => {
                let mut total = 0;
                for slot in &mut self.slots[..super::PERSONAL] {
                    if slot.count == 0
                        || filter.is_some_and(|item| {
                            item.id != slot.item.id
                                || item.block != slot.item.block
                                || item.meta != slot.item.meta
                        })
                    {
                        continue;
                    }
                    let remove = if maximum <= 0 {
                        i32::from(slot.count)
                    } else {
                        (maximum - total).min(i32::from(slot.count))
                    };
                    total += remove;
                    if maximum != 0 {
                        slot.count -= remove as u8;
                        slot.request = 0;
                        if slot.count == 0 {
                            *slot = Stack::default()
                        }
                        if maximum == total {
                            break;
                        }
                    }
                }
                Ok((if maximum == 0 { "Found" } else { "Cleared" }, total))
            }
        }
    }
    pub fn slot_packet(&self, index: usize) -> Packet {
        let mut p = Packet::new(0x32);
        let (window, slot) = if index == CURSOR {
            (124, 0)
        } else if index >= GRID {
            (
                124,
                ((if self.table().is_some() { 32 } else { 28 }) + index - GRID) as u32,
            )
        } else {
            (0, index as u32)
        };
        p.uint(window);
        p.uint(slot);
        p.raw(&[0, 0]);
        self.slots[index].write(&mut p);
        p
    }
    pub fn sync(&self, actor: u32, out: &mut Vec<Packet>) {
        out.push(self.contents(0, MAIN));
        out.push(self.slot_packet(CURSOR));
        out.push(self.hand().equipment(actor));
        out.push(self.contents(119, 1));
        out.push(self.contents(120, 4));
        self.grid_packets(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn give_clear_cursor_and_limits() {
        let mut inv = Inventory::default();
        let give = |args| Change::parse("give", args).unwrap();
        let clear = |args| Change::parse("clear", args).unwrap();
        for bad in [
            "dirt -1",
            "dirt 0",
            "dirt 32768",
            "unknown",
            "other:dirt 1",
            "dirt 1 extra",
        ] {
            assert!(Change::parse("give", bad).is_err());
        }
        assert!(Change::parse("clear", "dirt -2").is_err());
        assert_eq!(
            inv.apply_command(give("minecraft:dirt 70")),
            Ok(("Gave", 70))
        );
        assert_eq!((inv.slots[0].count, inv.slots[1].count), (64, 6));
        let id = inv.slots[1].id;
        assert_ne!(inv.slots[0].id, id);
        assert_eq!(inv.apply_command(clear("dirt 64")), Ok(("Cleared", 64)));
        assert_eq!(inv.apply_command(give("DIRT 8")), Ok(("Gave", 8)));
        assert_eq!(inv.slots[1].count, 14);
        assert_eq!(inv.slots[1].id, id);
        inv.slots.swap(1, CURSOR);
        assert_eq!(inv.apply_command(give("oak_planks")), Ok(("Gave", 64)));
        assert_eq!(inv.apply_command(clear("dirt 0")), Ok(("Found", 14)));
        assert_eq!(inv.apply_command(clear("dirt 4")), Ok(("Cleared", 4)));
        assert_eq!(inv.slots[CURSOR].count, 10);
        assert_eq!(&inv.slot_packet(CURSOR).0[..5], &[0x32, 124, 0, 0, 0]);
        assert_eq!(inv.apply_command(clear("dirt")), Ok(("Cleared", 10)));
        assert_eq!(inv.apply_command(give("dirt 32767")), Ok(("Gave", 35 * 64)));
        assert_eq!(inv.apply_command(give("dirt 1")), Ok(("Gave", 0)));
        assert_eq!(inv.apply_command(clear("")), Ok(("Cleared", 36 * 64)));
        assert!(inv.slots.iter().all(|s| *s == Stack::default()));
    }
}
