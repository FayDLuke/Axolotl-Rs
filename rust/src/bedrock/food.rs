//! Two ACTION_CLICK_AIR transactions start and finish eating. Keep the original
//! server stack identity until completion, including the selected hotbar slot.
use super::{
    inventory::{Hand, Item},
    GameMode, Slot,
};
use std::{collections::HashMap, sync::LazyLock};

type Food = (i32, f32, u8); // food points, saturation, max stack
pub(super) static FOODS: LazyLock<HashMap<i16, Food>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../protocol/2259/food.json")).unwrap());

#[derive(Clone, Copy)]
pub(super) struct Eating {
    hand: Hand,
    ticks: u8,
}
impl Slot {
    pub(super) fn tick_food(&mut self) {
        if let Some(eat) = &mut self.eating {
            if self.dead
                || self.mode == GameMode::Spectator
                || self.inventory.hand() != eat.hand
                || eat.ticks >= 100
            {
                self.eating = None;
            } else {
                eat.ticks += 1;
            }
        }
    }
    pub(super) fn click_air(&mut self, slot: i32, id: i16, peaceful: bool) {
        let hand = self.inventory.hand();
        let current = self.eating.take();
        if self.dead
            || self.mode == GameMode::Spectator
            || i32::from(hand.slot) != slot
            || hand.stack.item.id != id
            || hand.stack.count == 0
        {
            return;
        }
        let Some(&(points, saturation, _)) = FOODS.get(&id) else {
            if std::sync::Arc::make_mut(&mut self.inventory).equip_held(slot, id) {
                self.inventory_dirty = true;
            }
            return;
        };
        let name = hand.stack.item.equipment_name().expect("registered food");
        if self.finite()
            && self.vitals.food_level >= 20
            && !peaceful
            && !matches!(
                name,
                "minecraft:golden_apple"
                    | "minecraft:enchanted_golden_apple"
                    | "minecraft:honey_bottle"
            )
        {
            self.inventory_dirty = true;
            return;
        }
        let Some(started) = current else {
            self.eating = Some(Eating { hand, ticks: 0 });
            return;
        };
        // Allow a few ticks of transport jitter without allowing instant reuse.
        let minimum = if name == "minecraft:dried_kelp" {
            10
        } else {
            25
        };
        self.inventory_dirty = true;
        if started.hand != hand || started.ticks < minimum {
            return;
        }
        if self.finite() {
            let residue = match name {
                "minecraft:mushroom_stew" | "minecraft:rabbit_stew" | "minecraft:beetroot_soup" => {
                    Some("minecraft:bowl")
                }
                "minecraft:honey_bottle" => Some("minecraft:glass_bottle"),
                _ => None,
            }
            .map(|name| Item::by_name(name).expect("registered residue"));
            let mut next = (*self.inventory).clone();
            if !next.eat(residue) {
                return;
            }
            self.inventory = std::sync::Arc::new(next);
        }
        self.vitals.feed(points, saturation);
        let chance = |n, d| getrandom::u32().unwrap_or(0) % d < n;
        match name {
            "minecraft:golden_apple" => {
                self.food_effect(10, 100, 1);
                self.food_effect(22, 2400, 0);
            }
            "minecraft:enchanted_golden_apple" => {
                self.food_effect(10, 600, 1);
                self.food_effect(22, 2400, 3);
                self.food_effect(11, 6000, 0);
                self.food_effect(12, 6000, 0);
            }
            "minecraft:honey_bottle" => self.clear_effects(Some(19)),
            "minecraft:pufferfish" => {
                self.food_effect(17, 300, 2);
                self.food_effect(19, 1200, 3);
                self.food_effect(9, 300, 1);
            }
            "minecraft:spider_eye" => self.food_effect(19, 80, 0),
            "minecraft:poisonous_potato" if chance(60, 101) => self.food_effect(19, 100, 0),
            "minecraft:rotten_flesh" if chance(4, 5) => self.food_effect(17, 600, 0),
            "minecraft:chicken" if chance(3, 10) => self.food_effect(17, 600, 0),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{inventory::Change, Game, Inventory, Player};
    use crate::config::Settings;
    use std::sync::Arc;
    fn with_player(test: impl FnOnce(&mut Slot)) -> anyhow::Result<()> {
        let game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Tester".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut players = game.players.lock().unwrap();
        let slot = players.get_mut(&player.uuid).unwrap();
        slot.active = true;
        test(slot);
        Ok(())
    }
    fn give(slot: &mut Slot, name: &str) {
        slot.inventory = Arc::new(Inventory::default());
        Arc::make_mut(&mut slot.inventory)
            .apply_command(Change::parse("give", name).unwrap())
            .unwrap();
    }
    fn consume(slot: &mut Slot, ticks: usize) {
        let hand = slot.inventory.hand();
        slot.click_air(0, hand.stack.item.id, false);
        for _ in 0..ticks {
            slot.tick_food();
        }
        slot.click_air(0, hand.stack.item.id, false);
    }
    #[test]
    fn hunger_and_stack_checks() -> anyhow::Result<()> {
        with_player(|slot| {
            assert_eq!(FOODS.len(), 38);
            give(slot, "bread 2");
            consume(slot, 32);
            assert_eq!(slot.inventory.hand().stack.count, 2);
            slot.vitals.food_level = 8;
            slot.vitals.food_saturation_level = 0.;
            consume(slot, 1);
            assert_eq!(slot.vitals.food_level, 8);
            assert_eq!(slot.inventory.hand().stack.count, 2);
            consume(slot, 32);
            assert_eq!(slot.vitals.food_level, 13);
            assert_eq!(slot.vitals.food_saturation_level, 6.);
            assert_eq!(slot.inventory.hand().stack.count, 1);
            slot.click_air(0, slot.inventory.hand().stack.item.id, false);
            assert!(slot.eating.is_some());
            give(slot, "dried_kelp 1");
            slot.tick_food();
            assert!(slot.eating.is_none());
            consume(slot, 16);
            assert_eq!(slot.vitals.food_level, 14);
            assert_eq!(slot.inventory.hand().stack.count, 0);
            give(slot, "mushroom_stew");
            consume(slot, 32);
            assert_eq!(
                slot.inventory.hand().stack.item,
                Item::by_name("bowl").unwrap()
            );
            assert_eq!(slot.vitals.food_level, 20);
        })
    }
    #[test]
    fn food_effects_residue_and_creative() -> anyhow::Result<()> {
        with_player(|slot| {
            give(slot, "honey_bottle 2");
            slot.food_effect(19, 500, 1);
            consume(slot, 32);
            assert_eq!(slot.effects.level(19), 0.);
            assert_eq!(slot.inventory.hand().stack.count, 1);
            consume(slot, 32);
            assert_eq!(
                slot.inventory.hand().stack.item,
                Item::by_name("glass_bottle").unwrap()
            );
            give(slot, "enchanted_golden_apple 1");
            consume(slot, 32);
            assert_eq!(slot.vitals.absorption, 16.);
            assert_eq!(slot.effects.level(10), 2.);
            assert_eq!(slot.effects.level(11), 1.);
            assert_eq!(slot.effects.level(12), 1.);
            give(slot, "golden_apple 1");
            consume(slot, 32);
            assert_eq!(slot.vitals.absorption, 16.);
            slot.mode = GameMode::Creative;
            give(slot, "pufferfish 1");
            consume(slot, 32);
            assert_eq!(slot.inventory.hand().stack.count, 1);
            assert_eq!(slot.effects.level(19), 4.);
            assert_eq!(slot.effects.level(17), 3.);
            assert_eq!(slot.effects.level(9), 2.);
        })
    }
    #[test]
    fn no_inventory_space_rolls_back_bottle_and_effects() -> anyhow::Result<()> {
        with_player(|slot| {
            give(slot, "honey_bottle 2");
            Arc::make_mut(&mut slot.inventory)
                .apply_command(Change::parse("give", "dirt 32767").unwrap())
                .unwrap();
            slot.food_effect(19, 500, 1);
            consume(slot, 32);
            assert_eq!(slot.inventory.hand().stack.count, 2);
            assert_eq!(slot.effects.level(19), 2.);
        })
    }
}
