//! Map network stacks to the named item compounds in Human::saveNBT().
use super::{Inventory, Item, Stack, ARMOR, CATALOG, CURSOR, GRID, OFFHAND};
use anyhow::{ensure, Context, Result};
use fastnbt::Value;
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use std::{io::Read, sync::LazyLock};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Definition {
    id: i32,
    name: String,
    block: Value,
}
static STATES: LazyLock<Vec<(Item, Definition)>> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct Table {
        #[serde(rename = "Items")]
        items: Vec<Definition>,
    }
    let bytes = include_bytes!("../../../protocol/2259/item_states.zlib");
    let mut raw = Vec::new();
    ZlibDecoder::new(&bytes[..]).read_to_end(&mut raw).unwrap();
    let table: Table = fastnbt::from_bytes(&raw).unwrap();
    table
        .items
        .into_iter()
        .map(|def| {
            let item = CATALOG
                .iter()
                .find(|i| i.block as i32 == def.id)
                .expect("invalid item registry");
            (*item, def)
        })
        .collect()
});

impl Item {
    pub(in crate::bedrock) fn block_names() -> impl Iterator<Item = (i32, &'static str)> {
        STATES.iter().map(|(_, def)| (def.id, def.name.as_str()))
    }

    pub(crate) fn by_block(block: i32) -> Option<(Self, &'static str)> {
        let Some((item, def)) = STATES.iter().find(|(_, def)| def.id == block) else {
            return crate::bedrock::states::item(block);
        };
        Some((*item, def.name.strip_prefix("minecraft:")?))
    }
    pub(crate) fn by_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let name = name.strip_prefix("minecraft:").unwrap_or(&name);
        if name.ends_with("_potion") {
            if let Some(alias) = Item::potion(name) {
                return Some(alias);
            }
        }
        let name = if name == "shulker_box" {
            "undyed_shulker_box"
        } else {
            name
        };
        Item::vanilla(&format!("minecraft:{name}"))
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(crate) struct SavedStack<B = Value> {
    #[serde(default, skip_serializing_if = "no_slot")]
    slot: i8,
    count: i8,
    name: String,
    damage: i16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    creative_extra: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    items: Option<Vec<SavedStack<B>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    block: Option<B>,
    #[serde(rename = "tag", skip_serializing_if = "Option::is_none")]
    tag: Option<super::enchant::Tag>,
    #[serde(rename = "PMMPDataVersion")]
    version: i64,
}
// AxolotlContainers1 was written as JSON. JSON integers lose NBT tag widths
// (Byte, Int and Long), so fastnbt::Value cannot deserialize this field.
// Match the entire saved compound against the trusted protocol catalog, then
// recover the original typed tags. Player profiles use native NBT throughout.
impl SavedStack<serde_json::Value> {
    pub(in crate::bedrock) fn into_nbt(self) -> Result<SavedStack> {
        let block = if let Some(raw) = self.block {
            let mut found = None;
            for (_, def) in STATES.iter().filter(|(_, def)| def.name == self.name) {
                if serde_json::to_value(&def.block)? == raw {
                    found = Some(def.block.clone());
                    break;
                }
            }
            Some(found.with_context(|| format!("unsupported saved block {}", self.name))?)
        } else {
            None
        };
        Ok(SavedStack {
            slot: self.slot,
            count: self.count,
            name: self.name,
            damage: self.damage,
            creative_extra: self.creative_extra,
            items: self
                .items
                .map(|items| items.into_iter().map(Self::into_nbt).collect::<Result<_>>())
                .transpose()?,
            block,
            tag: self.tag,
            version: self.version,
        })
    }
}

fn no_slot(slot: &i8) -> bool {
    *slot == 0
}
impl Inventory {
    pub(crate) fn save(&self) -> Result<(i32, Vec<SavedStack>, Option<SavedStack>)> {
        let mut saved = Vec::new();
        // Keep overflow in private save slots when the main inventory is full.
        let mut snapshot = self.clone();
        snapshot.evacuate()?;
        let slots = snapshot.slots;
        let mut offhand = None;
        for (index, stack) in slots[..super::PERSONAL].iter().enumerate() {
            if stack.count == 0 {
                continue;
            }
            let (name, block) = if let Some(name) = stack.item.equipment_name() {
                (name.to_owned(), None)
            } else {
                let (_, def) = STATES
                    .iter()
                    .find(|(item, _)| item.block == stack.item.block && item.id == stack.item.id)
                    .context("unknown block item")?;
                (def.name.clone(), Some(def.block.clone()))
            };
            let saved_stack = SavedStack {
                slot: match index {
                    OFFHAND => 0,
                    CURSOR => 120,
                    GRID..=usize::MAX if index < GRID + 4 => (121 + index - GRID) as i8,
                    GRID..=usize::MAX => (110 + index - GRID - 4) as i8,
                    ARMOR..OFFHAND => (100 + index - ARMOR) as i8,
                    _ => (index + 9) as i8,
                },
                count: stack.count as i8,
                name,
                block,
                tag: stack.item.tag(),
                damage: i16::from(stack.item.meta),
                creative_extra: stack.item.saved_extra(),
                items: stack
                    .packed
                    .as_deref()
                    .map(super::Contents::save)
                    .transpose()?,
                version: 1,
            };
            if index == OFFHAND {
                offhand = Some(saved_stack);
            } else {
                saved.push(saved_stack);
            }
        }
        Ok((self.selected.into(), saved, offhand))
    }
    pub(crate) fn restore(
        selected: i32,
        stacks: Vec<SavedStack>,
        offhand: Option<SavedStack>,
    ) -> Result<Self> {
        ensure!((0..9).contains(&selected), "invalid selected slot");
        let mut inv = Self {
            selected: selected as u8,
            ..Default::default()
        };
        for (index, stack) in stacks
            .into_iter()
            .map(|s| {
                (
                    match s.slot {
                        9..=44 => Some(s.slot as usize - 9),
                        120 => Some(CURSOR),
                        110..=114 => Some(GRID + 4 + s.slot as usize - 110),
                        121..=124 => Some(GRID + s.slot as usize - 121),
                        100..=103 => Some(ARMOR + s.slot as usize - 100),
                        _ => None,
                    },
                    s,
                )
            })
            .chain(offhand.map(|s| ((s.slot == 0).then_some(OFFHAND), s)))
        {
            let index = index.context("invalid saved slot")?;
            ensure!(
                stack.version == 1 && (1..=64).contains(&stack.count),
                "invalid saved stack"
            );
            ensure!(inv.slots[index].count == 0, "duplicate inventory slot");
            let mut item = if let Some(block) = stack.block {
                STATES
                    .iter()
                    .find(|(_, def)| def.name == stack.name && def.block == block)
                    .context("unsupported saved block")?
                    .0
            } else {
                Item::vanilla(&stack.name)
                    .filter(|item| item.block == 0)
                    .context("unsupported saved equipment")?
            };
            item.meta = u8::try_from(stack.damage)?;
            item.restore_extra(stack.creative_extra.as_deref())?;
            ensure!(stack.count as u8 <= item.limit(), "stack exceeds capacity");
            if let Some(tag) = stack.tag {
                item.restore_tag(tag)?;
            }
            let packed = if let Some(items) = stack.items {
                ensure!(
                    item.is_shulker()
                        && stack.count == 1
                        && !items.is_empty()
                        && items.len() <= super::CAPACITY
                        && items.iter().all(|s| s.items.is_none()),
                    "invalid packed shulker"
                );
                Some(super::Contents::load(items, super::Container::Shulker)?)
            } else {
                None
            };
            inv.slots[index] = Stack {
                packed,
                item,
                count: stack.count as u8,
                id: inv.next_id,
                request: 0,
            };
            ensure!(inv.slots[index].fits(index), "invalid saved equipment");
            inv.next_id += 1;
        }
        Ok(inv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_block_compounds_match_the_complete_registry_state() -> Result<()> {
        let mut inv = Inventory::default();
        inv.apply_command(super::super::Change::Give(
            Item::by_name("oak_log").unwrap(),
            1,
        ))
        .unwrap();
        let mut raw = serde_json::to_value(&inv.save()?.1[0])?;
        assert_eq!(raw["Block"]["version"], 18168865);
        for key in ["version", "states", "name", "PMMPDataVersion"] {
            let mut invalid = raw.clone();
            invalid["Block"][key] = serde_json::json!(999);
            let saved: SavedStack<serde_json::Value> = serde_json::from_value(invalid)?;
            assert!(saved.into_nbt().is_err());
        }
        raw["Name"] = serde_json::json!("minecraft:stone");
        let saved: SavedStack<serde_json::Value> = serde_json::from_value(raw)?;
        assert!(saved.into_nbt().is_err());
        Ok(())
    }

    #[test]
    fn rejects_unknown_potion_and_non_potion_metadata() -> Result<()> {
        for (name, damage) in [
            ("potion", -1),
            ("potion", 49),
            ("potion", 256),
            ("bread", 1),
        ] {
            let mut inv = Inventory::default();
            inv.apply_command(super::super::Change::Give(Item::by_name(name).unwrap(), 1))
                .unwrap();
            let (selected, mut stacks, offhand) = inv.save()?;
            stacks[0].damage = damage;
            assert!(Inventory::restore(selected, stacks, offhand).is_err());
        }
        Ok(())
    }

    #[test]
    fn cursor_returns_without_changing_live_inventory() -> Result<()> {
        let mut inv = Inventory::default();
        inv.slots[1] = Stack {
            item: CATALOG[0],
            count: 60,
            id: 1,
            request: 0,
            packed: None,
        };
        inv.slots[CURSOR] = Stack {
            count: 10,
            id: 2,
            ..inv.slots[1].clone()
        };
        let (selected, saved, offhand) = inv.save()?;
        assert_eq!(inv.slots[CURSOR].count, 10);
        assert_eq!(inv.slots[1].count, 60);
        let restored = Inventory::restore(selected, saved, offhand)?;
        assert_eq!(restored.slots[0].count, 6);
        assert_eq!(restored.slots[1].count, 64);
        assert_eq!(restored.slots[CURSOR].count, 0);
        Ok(())
    }
    #[test]
    fn saved_stacks_use_names_and_fresh_network_ids() -> Result<()> {
        for item in CATALOG.iter() {
            let mut inv = Inventory {
                selected: 8,
                ..Default::default()
            };
            let stack = Stack {
                item: *item,
                count: item.limit(),
                id: 90,
                request: -9,
                packed: None,
            };
            inv.slots[8] = stack.clone();
            inv.slots[35] = stack.clone();
            let (selected, saved, offhand) = inv.save()?;
            assert_eq!(saved[0].slot, 17);
            assert_eq!(saved[1].slot, 44);
            assert!(Inventory::restore(selected, vec![saved[0].clone(); 2], None).is_err());
            let restored = Inventory::restore(selected, saved, offhand)?;
            assert_eq!(
                restored.hand().stack,
                Stack {
                    id: 1,
                    request: 0,
                    ..stack
                }
            );
            assert_eq!(restored.slots[35].id, 2);
        }
        assert!(Inventory::restore(9, vec![], None).is_err());
        Ok(())
    }
}
