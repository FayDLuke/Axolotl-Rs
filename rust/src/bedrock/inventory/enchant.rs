//! Enchantment IDs from EnchantmentIds.php and limits from VanillaEnchantmentsInputs.php.
use super::{Inventory, Item, Packet, ARMOR, OFFHAND};
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};

const TYPES: [(&str, i16, u8); 24] = [
    ("protection", 0, 4),
    ("fire_protection", 1, 4),
    ("feather_falling", 2, 4),
    ("blast_protection", 3, 4),
    ("projectile_protection", 4, 4),
    ("thorns", 5, 3),
    ("respiration", 6, 3),
    ("aqua_affinity", 8, 1),
    ("sharpness", 9, 5),
    ("knockback", 12, 2),
    ("fire_aspect", 13, 2),
    ("looting", 14, 3),
    ("efficiency", 15, 5),
    ("silk_touch", 16, 1),
    ("unbreaking", 17, 3),
    ("fortune", 18, 3),
    ("power", 19, 5),
    ("punch", 20, 2),
    ("flame", 21, 1),
    ("infinity", 22, 1),
    ("frost_walker", 25, 2),
    ("mending", 26, 1),
    ("vanishing", 28, 1),
    ("swift_sneak", 37, 3),
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: i16,
    lvl: i16,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tag {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ench: Vec<Entry>,
    #[serde(default, rename = "Damage", skip_serializing_if = "is_zero")]
    damage: i32,
}
fn is_zero(value: &i32) -> bool {
    *value == 0
}

pub(super) fn parse(name: &str, value: Option<&str>) -> Result<(usize, u8), &'static str> {
    let index = TYPES
        .iter()
        .position(|&(n, ..)| n.eq_ignore_ascii_case(name))
        .ok_or("Unknown enchantment")?;
    let level = value
        .unwrap_or("1")
        .parse::<u8>()
        .ok()
        .filter(|lvl| (1..=TYPES[index].2).contains(lvl))
        .ok_or("Invalid enchantment level")?;
    Ok((index, level))
}

impl Item {
    pub(crate) fn level(&self, name: &str) -> u8 {
        self.levels[TYPES
            .iter()
            .position(|e| e.0 == name)
            .expect("known enchantment")]
    }
    pub(super) fn tag(&self) -> Option<Tag> {
        if self.damage == 0 && self.levels == [0; TYPES.len()] {
            return None;
        }
        let ench = self
            .levels
            .iter()
            .enumerate()
            .filter_map(|(i, &lvl)| {
                (lvl != 0).then_some(Entry {
                    id: TYPES[i].1,
                    lvl: i16::from(lvl),
                })
            })
            .collect();
        Some(Tag {
            ench,
            damage: i32::from(self.damage),
        })
    }
    pub(super) fn restore_tag(&mut self, tag: Tag) -> anyhow::Result<()> {
        if tag.damage != 0 {
            let durability = self
                .tool()
                .map(|t| t.durability)
                .or_else(|| self.armor().map(|a| a.2))
                .context("damage on non-durable item")?;
            ensure!(
                (1..i32::from(durability)).contains(&tag.damage),
                "invalid damage"
            );
            self.damage = tag.damage as u16;
        }
        for entry in tag.ench {
            let i = TYPES
                .iter()
                .position(|e| e.1 == entry.id)
                .context("unknown enchantment")?;
            ensure!(
                self.levels[i] == 0 && (1..=i16::from(TYPES[i].2)).contains(&entry.lvl),
                "invalid enchantment"
            );
            self.levels[i] = entry.lvl as u8;
        }
        Ok(())
    }
    // ItemStackExtraData embeds little-endian NBT. The .dat serializer uses big endian.
    pub(super) fn write_extra(&self, packet: &mut Packet, packed: Option<&super::Contents>) {
        if !self.creative_extra.is_empty() {
            packet.bytes(self.creative_extra);
            return;
        }
        let shield = self.equipment_name() == Some("minecraft:shield");
        let tag = self.tag();
        if tag.is_none() && packed.is_none() {
            packet.bytes(if shield { &[0; 18] } else { &[0; 10] });
            return;
        }
        let mut extra = vec![0xff, 0xff, 1, 10, 0, 0];
        if let Some(tag) = tag {
            tag.write_fields(&mut extra);
        }
        if let Some(contents) = packed {
            contents.write_items(&mut extra);
        }
        extra.extend_from_slice(&[0; 9]); // end compound, empty canPlaceOn and canDestroy
        if shield {
            extra.extend_from_slice(&[0; 8]);
        }
        packet.bytes(&extra);
    }
}

impl Tag {
    pub(super) fn write_fields(self, extra: &mut Vec<u8>) {
        if self.damage > 0 {
            extra.extend_from_slice(b"\x03\x06\0Damage");
            extra.extend_from_slice(&self.damage.to_le_bytes());
        }
        if !self.ench.is_empty() {
            extra.extend_from_slice(b"\x09\x04\0ench\x0a");
            extra.extend_from_slice(&(self.ench.len() as i32).to_le_bytes());
            for entry in self.ench {
                extra.extend_from_slice(b"\x02\x02\0id");
                extra.extend_from_slice(&entry.id.to_le_bytes());
                extra.extend_from_slice(b"\x02\x03\0lvl");
                extra.extend_from_slice(&entry.lvl.to_le_bytes());
                extra.push(0);
            }
        }
    }
}

impl Inventory {
    // ExperienceManager::onPickupXp chooses from *all* equipped durable
    // Mending items, including undamaged ones. A book in hand is ineligible.
    fn mending_slots(&self) -> impl Iterator<Item = usize> + '_ {
        [self.selected as usize, OFFHAND]
            .into_iter()
            .chain(ARMOR..OFFHAND)
            .filter(|&i| {
                let stack = &self.slots[i];
                stack.count != 0
                    && stack.item.level("mending") != 0
                    && (stack.item.tool().is_some() || stack.item.armor().is_some())
            })
    }

    // Consume two points of damage per orb point. An odd last point of
    // damage costs one XP too. Unspent XP goes to the player.
    pub(crate) fn mend(&mut self, points: i32) -> i32 {
        let mut slots = [0; 6];
        let mut count = 0;
        for slot in self.mending_slots() {
            slots[count] = slot;
            count += 1;
        }
        let choice = match count {
            0 => return points,
            1 => 0,
            _ => getrandom::u32().unwrap_or(0) as usize % count,
        };
        let stack = &mut self.slots[slots[choice]];
        let repaired = i32::from(stack.item.damage).min(points.saturating_mul(2));
        if repaired <= 0 {
            return points;
        }
        stack.item.damage -= repaired as u16;
        stack.request = 0;
        points - (repaired + 1) / 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::{Change, Inventory, SavedStack, Stack};

    fn run(inv: &mut Inventory, cmd: &str, args: &str) -> Result<i32, &'static str> {
        inv.apply_command(Change::parse(cmd, args)?).map(|(_, n)| n)
    }
    fn roundtrip(inv: &Inventory) -> anyhow::Result<Inventory> {
        let (selected, saved, offhand) = inv.save()?;
        let restored = saved
            .into_iter()
            .map(|stack| fastnbt::from_bytes::<SavedStack>(&fastnbt::to_bytes(&stack)?))
            .collect::<Result<Vec<_>, _>>()?;
        Inventory::restore(selected, restored, offhand)
    }
    #[test]
    fn mending_consumes_only_needed_points_and_persists() -> anyhow::Result<()> {
        let mut inv = Inventory::default();
        assert_eq!(run(&mut inv, "give", "iron_pickaxe"), Ok(1));
        for _ in 0..5 {
            assert!(inv.wear(false));
        }
        assert_eq!(inv.mend(5), 5);
        assert_eq!(run(&mut inv, "enchant", "mending"), Ok(1));
        assert_eq!(inv.mend(2), 0);
        assert_eq!(inv.hand().stack.item.damage, 1);
        assert_eq!(inv.mend(7), 6);
        assert_eq!(inv.mend(7), 7);
        let restored = roundtrip(&inv)?;
        assert_eq!(restored.hand().stack.item.damage, 0);
        assert_eq!(restored.hand().stack.item.level("mending"), 1);
        Ok(())
    }

    #[test]
    fn mending_targets_equipped_durables_even_when_undamaged() {
        let mut inv = Inventory::default();
        assert_eq!(run(&mut inv, "give", "diamond_helmet"), Ok(1));
        assert_eq!(run(&mut inv, "enchant", "mending"), Ok(1));
        assert!(inv.equip_held(0, inv.hand().stack.item.id));
        inv.wear_armor(12.);
        assert_eq!(inv.slots[ARMOR].item.damage, 3);
        assert_eq!(run(&mut inv, "give", "iron_pickaxe"), Ok(1));
        assert_eq!(run(&mut inv, "enchant", "mending"), Ok(1));
        assert_eq!(inv.mending_slots().collect::<Vec<_>>(), [0, ARMOR]);
        inv.selected = 1;
        assert_eq!(run(&mut inv, "give", "book 1"), Ok(1));
        assert_eq!(run(&mut inv, "enchant", "mending"), Ok(1));
        assert_eq!(inv.mending_slots().collect::<Vec<_>>(), [ARMOR]);
        assert_eq!(inv.mend(4), 2);
        assert_eq!(inv.slots[ARMOR].item.damage, 0);
    }

    #[test]
    fn tool_stacks_durability_and_tags() -> anyhow::Result<()> {
        let mut inv = Inventory::default();
        assert!(run(&mut inv, "enchant", "sharpness").is_err());
        assert_eq!(run(&mut inv, "give", "golden_sword 2"), Ok(2));
        assert_eq!(inv.hand().stack.count, 1);
        assert_eq!(inv.slots[1].count, 1);
        assert_eq!(inv.hand().placement(0, inv.hand().stack.item.id), None);
        let id = inv.hand().stack.id;
        for bad in [
            "sharpness 6",
            "sharpness 0",
            "fortune -1",
            "smite",
            "infinity 1 x",
        ] {
            assert!(run(&mut inv, "enchant", bad).is_err());
        }
        assert_eq!(id, inv.hand().stack.id);
        assert_eq!(run(&mut inv, "enchant", "sharpness 4"), Ok(1));
        assert_ne!(id, inv.hand().stack.id);
        assert_eq!(run(&mut inv, "enchant", "sharpness 5"), Ok(1));
        assert_eq!(run(&mut inv, "enchant", "knockback"), Ok(1));
        for _ in 0..16 {
            assert!(inv.wear(false));
        }
        let mut restored = roundtrip(&inv)?;
        let item = restored.hand().stack.item;
        assert_eq!(item.damage, 32);
        assert_eq!(item.level("sharpness"), 5);
        assert_eq!(item.level("knockback"), 1);
        assert_eq!(item, inv.hand().stack.item);
        assert!(restored.wear(true));
        assert_eq!(restored.hand().stack, Stack::default());
        assert_eq!(restored.slots[1].item.damage, 0);
        Ok(())
    }

    #[test]
    fn books_and_vanishing_stacks() -> anyhow::Result<()> {
        let mut inv = Inventory::default();
        assert_eq!(run(&mut inv, "give", "book 2"), Ok(2));
        assert!(run(&mut inv, "enchant", "power").is_err());
        assert_eq!(run(&mut inv, "clear", "book 1"), Ok(1));
        for (name, _, limit) in TYPES {
            assert_eq!(run(&mut inv, "enchant", &format!("{name} {limit}")), Ok(1));
        }
        assert_eq!(
            inv.hand().stack.item.equipment_name(),
            Some("minecraft:enchanted_book")
        );
        assert_eq!(run(&mut inv, "give", "dirt 4"), Ok(4));
        let mut restored = roundtrip(&inv)?;
        assert_eq!(restored.hand().stack.item, inv.hand().stack.item);
        let drops = restored.take_on_death();
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].count, 4);
        assert!(restored.take_on_death().is_empty());
        Ok(())
    }

    #[test]
    fn rejects_invalid_tags() {
        let mut item = Item::by_name("dirt").unwrap();
        for (id, lvl, damage) in [(9, 6, 0), (9, 1, 10), (100, 1, 0), (1, -1, 0)] {
            assert!(item
                .restore_tag(Tag {
                    ench: vec![Entry { id, lvl }],
                    damage
                })
                .is_err());
        }
    }
}
