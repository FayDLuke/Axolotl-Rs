//! Non-block items from BedrockData. Values follow ToolTier and the individual tool classes.
use super::{Inventory, Item, Stack};
use std::{collections::HashMap, sync::LazyLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Sword,
    Axe,
    Pickaxe,
    Shovel,
    Hoe,
    Shears,
    CarrotStick,
    Igniter,
    Bow,
    None,
}
#[derive(Clone, Copy)]
pub(crate) struct Tool {
    pub kind: Kind,
    pub durability: u16,
    attack: u8,
    speed: u16,
}

static EQUIPMENT: LazyLock<HashMap<i16, (&'static str, Option<Tool>)>> = LazyLock::new(|| {
    let ids: HashMap<&str, i16> =
        serde_json::from_str(include_str!("../../../protocol/2259/equipment.json")).unwrap();
    ids.into_iter()
        .map(|(name, id)| {
            let tool = match name {
                "minecraft:shears" => Some(Tool {
                    kind: Kind::Shears,
                    durability: 239,
                    attack: 1,
                    speed: 5,
                }),
                "minecraft:carrot_on_a_stick" => Some(Tool {
                    kind: Kind::CarrotStick,
                    durability: 25,
                    attack: 1,
                    speed: 1,
                }),
                "minecraft:fishing_rod"
                | "minecraft:saddle"
                | "minecraft:bucket"
                | "minecraft:milk_bucket"
                | "minecraft:potion"
                | "minecraft:bowl"
                | "minecraft:glass_bottle"
                | "minecraft:book"
                | "minecraft:enchanted_book"
                | "minecraft:totem_of_undying" => None,
                _ if super::crafting::MATERIALS.contains(&id)
                    || super::armor::ARMOR_TYPES.contains_key(&id)
                    || crate::bedrock::food::FOODS.contains_key(&id) =>
                {
                    None
                }
                _ => {
                    let (tier, kind) = name
                        .strip_prefix("minecraft:")
                        .unwrap()
                        .split_once('_')
                        .unwrap();
                    let (durability, base, speed) = match tier {
                        "wooden" => (60, 5, 2),
                        "golden" => (33, 5, 12),
                        "stone" => (132, 6, 4),
                        "copper" => (191, 6, 5),
                        "iron" => (251, 7, 6),
                        "diamond" => (1562, 8, 8),
                        "netherite" => (2032, 9, 9),
                        _ => panic!("unknown tier"),
                    };
                    let (kind, attack) = match kind {
                        "sword" => (Kind::Sword, base),
                        "axe" => (Kind::Axe, base - 1),
                        "pickaxe" => (Kind::Pickaxe, base - 2),
                        "shovel" => (Kind::Shovel, base - 3),
                        "hoe" => (Kind::Hoe, 1),
                        _ => panic!("unknown tool"),
                    };
                    Some(Tool {
                        kind,
                        durability,
                        attack,
                        speed,
                    })
                }
            };
            (id, (name, tool))
        })
        .collect()
});
impl Item {
    pub(super) fn equipment(name: &str) -> Option<Self> {
        EQUIPMENT.iter().find_map(|(&id, &(n, _))| {
            (name == n).then_some(Item {
                id,
                ..Default::default()
            })
        })
    }
    pub(in crate::bedrock) fn identifier(self) -> Option<&'static str> {
        self.vanilla_name()?.strip_prefix("minecraft:")
    }
    pub(crate) fn equipment_name(self) -> Option<&'static str> {
        if self.block != 0 {
            return None;
        }
        self.vanilla_name()
    }
    pub(super) fn tool(self) -> Option<Tool> {
        if self.block != 0 {
            return None;
        }
        if self.equipment_name() == Some("minecraft:bow") {
            return Some(Tool {
                kind: Kind::Bow,
                durability: 385,
                attack: 1,
                speed: 1,
            });
        }
        if self.equipment_name() == Some("minecraft:flint_and_steel") {
            return Some(Tool {
                kind: Kind::Igniter,
                durability: 65,
                attack: 1,
                speed: 1,
            });
        }
        EQUIPMENT.get(&self.id)?.1
    }
    pub(in crate::bedrock) fn limit(self) -> u8 {
        crate::bedrock::food::FOODS
            .get(&self.id)
            .map_or_else(|| self.vanilla_limit(), |f| f.2)
    }
    pub(in crate::bedrock) fn tool_kind(self) -> Option<Kind> {
        self.tool().map(|tool| tool.kind)
    }
    pub(crate) fn attack_points(self) -> f32 {
        f32::from(self.tool().map_or(1, |t| t.attack))
    }
    pub(crate) fn mining_speed(self, needed: Kind) -> u16 {
        if let Some(tool) = self.tool().filter(|t| t.kind == needed) {
            let level = u16::from(self.level("efficiency"));
            tool.speed + if level == 0 { 0 } else { level * level + 1 }
        } else {
            1
        }
    }
}

impl Inventory {
    pub(crate) fn spend_boost(&mut self) -> bool {
        let stack = &mut self.slots[self.selected as usize];
        if stack.item.equipment_name() != Some("minecraft:carrot_on_a_stick")
            || stack.item.damage > 18
        {
            return false;
        }
        stack.item.damage += 7;
        stack.request = 0;
        if stack.item.damage == 25 {
            stack.item = Item::by_name("fishing_rod").unwrap();
        }
        true
    }
    pub(crate) fn wear(&mut self, attack: bool) -> bool {
        let stack = &mut self.slots[self.selected as usize];
        let Some(tool) = stack.item.tool() else {
            return false;
        };
        let cost = match (tool.kind, attack) {
            (Kind::CarrotStick, _) | (Kind::Igniter, true) => return false,
            (Kind::Sword, false) | (Kind::Axe | Kind::Pickaxe | Kind::Shovel, true) => 2,
            _ => 1,
        };
        let level = u32::from(stack.item.level("unbreaking"));
        let amount = (0..cost)
            .filter(|_| level == 0 || getrandom::u32().unwrap_or(0) <= u32::MAX / (level + 1))
            .count() as u16;
        if amount == 0 {
            return false;
        }
        stack.item.damage += amount;
        stack.request = 0;
        if stack.item.damage >= tool.durability {
            *stack = Stack::default();
        }
        true
    }
}
