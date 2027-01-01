//! Two ACTION_CLICK_AIR transactions start and finish eating. Keep the original
//! server stack identity until completion, including the selected hotbar slot.
use super::{
    inventory::{Hand, Item},
    wire::Packet,
    world::{AIR, EYE_HEIGHT},
    world_event::Kind,
    Game, GameMode, Pose, Slot, Terrain,
};
use std::{collections::HashMap, sync::LazyLock};

type Food = (i32, f32, u8); // food points, saturation, max stack
pub(super) static FOODS: LazyLock<HashMap<i16, Food>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../protocol/2259/food.json")).unwrap());

#[derive(Clone)]
pub(super) struct Eating {
    hand: Hand,
    ticks: u8,
}
impl Slot {
    pub(super) fn animate_eating(&self, game: &Game) {
        if let Some(eat) = self.eating.as_ref().filter(|eat| {
            eat.hand.stack.item.identifier() != Some("bow") && eat.ticks % 4 == 0 && eat.ticks != 0
        }) {
            game.emit(
                self.pose.position,
                Kind::Eating(self.actor),
                (i32::from(eat.hand.stack.item.id) << 16) | i32::from(eat.hand.stack.item.meta),
            );
        }
    }
    pub(super) fn tick_food(&mut self) {
        self.throw_delay = self.throw_delay.saturating_sub(1);
        self.pearl_delay = self.pearl_delay.saturating_sub(1);
        self.chorus_cooldown = self.chorus_cooldown.saturating_sub(1);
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
    pub(super) fn release_bow(&mut self, game: &Game, slot: i32, held: (i16, u32)) {
        let Some(draw) = self.eating.take() else {
            return;
        };
        let item = draw.hand.stack.item;
        if self.dead
            || self.mode == GameMode::Spectator
            || draw.hand != self.inventory.hand()
            || i32::from(draw.hand.slot) != slot
            || held != (item.id, u32::from(item.meta))
            || item.identifier() != Some("bow")
        {
            return;
        }
        let t = (f32::from(draw.ticks) / 20.).min(1.);
        let strength = t * (t + 2.) / 3.;
        if strength >= 0.1 {
            self.launch(game, item, strength);
        }
    }
    pub(super) fn click_air(
        &mut self,
        game: &Game,
        slot: i32,
        (id, meta): (i16, u32),
        peaceful: bool,
        out: &mut Vec<Packet>,
    ) {
        let hand = self.inventory.hand();
        let current = self.eating.take();
        if self.dead
            || self.mode == GameMode::Spectator
            || i32::from(hand.slot) != slot
            || hand.stack.item.id != id
            || u32::from(hand.stack.item.meta) != meta
            || hand.stack.count == 0
        {
            return;
        }
        let name = hand.stack.item.equipment_name();
        if name == Some("minecraft:carrot_on_a_stick") {
            self.boost_pig(game);
            return;
        }
        if name == Some("minecraft:bow") {
            self.eating = Some(Eating { hand, ticks: 0 });
            return;
        }
        if self.launch(game, hand.stack.item, 0.) {
            return;
        }
        let potion = hand.stack.item.potion_effects();
        let drink = name == Some("minecraft:milk_bucket") || potion.is_some();
        let chorus = name == Some("minecraft:chorus_fruit");
        if chorus && self.chorus_cooldown != 0 {
            self.inventory_dirty = true;
            return;
        }
        let food = FOODS.get(&id);
        if !drink && food.is_none() {
            if std::sync::Arc::make_mut(&mut self.inventory).equip_held(slot, id) {
                self.inventory_dirty = true;
                game.emit(
                    self.pose.feet(),
                    Kind::Sound(hand.stack.item.equip_sound()),
                    -1,
                );
            }
            return;
        };
        let name = name.expect("registered consumable");
        if self.finite()
            && self.vitals.food_level >= 20
            && !peaceful
            && !drink
            && !chorus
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
                "minecraft:honey_bottle" | "minecraft:potion" => Some("minecraft:glass_bottle"),
                "minecraft:milk_bucket" => Some("minecraft:bucket"),
                _ => None,
            }
            .map(|name| Item::by_name(name).expect("registered residue"));
            let mut next = (*self.inventory).clone();
            if !next.eat(residue) {
                return;
            }
            self.inventory = std::sync::Arc::new(next);
        }
        if let Some(effects) = potion {
            game.emit(self.pose.feet(), Kind::Sound("bottle.empty"), -1);
            for &(id, duration, amplifier) in effects {
                self.food_effect(id, duration, amplifier);
            }
            return;
        }
        if let Some(&(points, saturation, _)) = food {
            self.vitals.feed(points, saturation);
            game.emit(self.pose.feet(), Kind::Sound("burp"), -1);
        }
        let chance = |n, d| getrandom::u32().unwrap_or(0) % d < n;
        match name {
            "minecraft:milk_bucket" => self.clear_effects(None),
            "minecraft:chorus_fruit" => {
                self.chorus_cooldown = 20;
                let mut packet = Packet::new(0xb0);
                packet.string("chorus_fruit");
                packet.int(20);
                out.push(packet);
                let mut bytes = [0; 48];
                if getrandom::fill(&mut bytes).is_ok() {
                    let offsets = bytes
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .map(|v| v.map(|n| i32::from(n % 17) - 8));
                    if let Some(target) = chorus_target(&game.terrain, self.pose, offsets) {
                        game.emit(self.pose.feet(), Kind::Level(1018), 0);
                        self.teleport(target);
                        game.emit(target.feet(), Kind::Level(1018), 0);
                    }
                }
            }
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

// ChorusFruit::onConsume. Search downward from each sample for a solid
// floor with two free cells. Water and partial blocks aren't modeled yet.
fn chorus_target(
    terrain: &Terrain,
    pose: Pose,
    offsets: impl Iterator<Item = [i32; 3]>,
) -> Option<Pose> {
    let [ox, oy, oz] = pose.block();
    for [dx, dy, dz] in offsets.take(16) {
        let (x, mut y, z) = (ox + dx, (oy.min(320) + dy).min(319), oz + dz);
        if !(-30_000_000..30_000_000).contains(&x) || !(-30_000_000..30_000_000).contains(&z) {
            continue;
        }
        while y >= -64 && terrain.get([x, y, z]) == AIR {
            y -= 1;
        }
        if !(-64..=317).contains(&y)
            || terrain.get([x, y + 1, z]) != AIR
            || terrain.get([x, y + 2, z]) != AIR
        {
            continue;
        }
        return Some(Pose {
            position: [x as f32 + 0.5, (y + 1) as f32 + EYE_HEIGHT, z as f32 + 0.5],
            rotation: pose.rotation,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{inventory::Change, Inventory, Player};
    use crate::config::Settings;
    use std::sync::Arc;
    fn with_player(test: impl FnOnce(&Game, &mut Slot)) -> anyhow::Result<()> {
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
        test(&game, slot);
        Ok(())
    }
    fn give(slot: &mut Slot, name: &str) {
        slot.inventory = Arc::new(Inventory::default());
        Arc::make_mut(&mut slot.inventory)
            .apply_command(Change::parse("give", name).unwrap())
            .unwrap();
    }
    fn consume(game: &Game, slot: &mut Slot, ticks: usize) {
        let item = slot.inventory.hand().stack.item;
        let held = (item.id, u32::from(item.meta));
        slot.click_air(game, 0, held, false, &mut vec![]);
        for _ in 0..ticks {
            slot.tick_food();
        }
        slot.click_air(game, 0, held, false, &mut vec![]);
    }
    #[test]
    fn potion_checks_variant_and_duration_even_at_full_hunger() -> anyhow::Result<()> {
        with_player(|game, slot| {
            give(slot, "strong_turtle_master_potion");
            let hand = slot.inventory.hand();
            slot.vitals.food_level = 20;
            consume(game, slot, 1);
            assert_eq!(slot.inventory.hand(), hand);
            assert!(slot.effects.save().is_empty());

            let id = hand.stack.item.id;
            slot.click_air(game, 0, (id, 39), false, &mut vec![]);
            for _ in 0..32 {
                slot.tick_food();
            }
            slot.click_air(game, 0, (id, 37), false, &mut vec![]);
            assert_eq!(slot.inventory.hand(), hand);
            assert!(slot.effects.save().is_empty());

            consume(game, slot, 32);
            assert_eq!(
                slot.inventory.hand().stack.item,
                Item::by_name("glass_bottle").unwrap()
            );
            assert_eq!(slot.vitals.food_level, 20);
            assert_eq!(slot.effects.level(2), 6.);
            assert_eq!(slot.effects.level(11), 4.);
            for _ in 0..399 {
                slot.tick_effects();
            }
            assert_eq!(slot.effects.level(2), 6.);
            slot.tick_effects();
            assert!(slot.effects.save().is_empty());
        })
    }

    #[test]
    fn instant_potions_apply_once_and_creative_keeps_the_bottle() -> anyhow::Result<()> {
        with_player(|game, slot| {
            give(slot, "harming_potion");
            slot.vitals.health = 20.;
            consume(game, slot, 32);
            slot.tick_effects();
            slot.tick_effects();
            assert_eq!(slot.vitals.health, 14.);
            assert!(slot.effects.save().is_empty());

            slot.mode = GameMode::Creative;
            slot.vitals.health = 8.;
            give(slot, "strong_healing_potion");
            let hand = slot.inventory.hand();
            consume(game, slot, 32);
            slot.tick_effects();
            slot.tick_effects();
            assert_eq!(slot.vitals.health, 16.);
            assert_eq!(slot.inventory.hand(), hand);
            assert!(slot.effects.save().is_empty());
        })
    }

    #[test]
    fn milk_clears_effects_and_leaves_an_empty_bucket_only_in_survival() -> anyhow::Result<()> {
        with_player(|game, slot| {
            for mode in [GameMode::Survival, GameMode::Creative] {
                slot.mode = mode;
                give(slot, "milk_bucket");
                slot.food_effect(19, 200, 0);
                slot.food_effect(22, 200, 0);
                slot.vitals.food_level = 13;
                consume(game, slot, 5);
                assert_eq!(slot.effects.level(19), 1.);
                assert_eq!(
                    slot.inventory.hand().stack.item,
                    Item::by_name("milk_bucket").unwrap()
                );
                consume(game, slot, 32);
                assert!(slot.effects.save().is_empty());
                assert_eq!(slot.vitals.absorption, 0.);
                assert_eq!(slot.vitals.food_level, 13);
                let held = if slot.finite() {
                    "bucket"
                } else {
                    "milk_bucket"
                };
                assert_eq!(
                    slot.inventory.hand().stack.item,
                    Item::by_name(held).unwrap()
                );
                assert_eq!(
                    slot.inventory.hand().stack.item.limit(),
                    if slot.finite() { 16 } else { 1 }
                );
            }
        })
    }

    #[test]
    fn chorus_requires_two_air_blocks_and_stops_after_sixteen_attempts() {
        let terrain = Terrain::default();
        let pose = Pose::default();
        assert!(terrain.change([0, 5, 0], AIR, super::super::world::DIRT));
        let blocked = std::iter::repeat_n([0, 0, 0], 16);
        assert!(chorus_target(&terrain, pose, blocked.chain([[1, 0, 0]])).is_none());
        let destination = chorus_target(
            &terrain,
            pose,
            [[0, 0, 0], [1, -8, 0], [4, 7, -5]].into_iter(),
        )
        .unwrap();
        assert_eq!(destination.block(), [4, 4, -5]);
        assert_eq!(destination.rotation, pose.rotation);
    }

    #[test]
    fn chorus_teleports_and_enforces_the_server_cooldown() -> anyhow::Result<()> {
        with_player(|game, slot| {
            give(slot, "chorus_fruit 2");
            slot.pose.position[1] = 14. + EYE_HEIGHT;
            slot.fall_distance = 10.;
            let id = slot.inventory.hand().stack.item.id;
            let mut packets = Vec::new();
            slot.click_air(game, 0, (id, 0), false, &mut packets);
            for _ in 0..32 {
                slot.tick_food();
            }
            slot.click_air(game, 0, (id, 0), false, &mut packets);
            assert_eq!(packets.len(), 1);
            assert_eq!(packets[0].0, b"\xb0\x01\x0cchorus_fruit\x28");
            let [x, y, z] = slot.pose.block();
            assert!(x.abs() <= 8 && z.abs() <= 8);
            assert_eq!(y, 4);
            assert_eq!(slot.fall_distance, 0.);
            assert_eq!(slot.teleport_id, 1);
            assert_eq!(slot.inventory.hand().stack.count, 1);
            for _ in 0..19 {
                slot.tick_food();
            }
            slot.click_air(game, 0, (id, 0), false, &mut packets);
            assert!(slot.eating.is_none());
            slot.tick_food();
            slot.click_air(game, 0, (id, 0), false, &mut packets);
            assert!(slot.eating.is_some());
        })
    }

    #[test]
    fn hunger_and_stack_checks() -> anyhow::Result<()> {
        with_player(|game, slot| {
            assert_eq!(FOODS.len(), 39);
            give(slot, "bread 2");
            consume(game, slot, 32);
            assert_eq!(slot.inventory.hand().stack.count, 2);
            slot.vitals.food_level = 8;
            slot.vitals.food_saturation_level = 0.;
            consume(game, slot, 1);
            assert_eq!(slot.vitals.food_level, 8);
            assert_eq!(slot.inventory.hand().stack.count, 2);
            consume(game, slot, 32);
            assert_eq!(slot.vitals.food_level, 13);
            assert_eq!(slot.vitals.food_saturation_level, 6.);
            assert_eq!(slot.inventory.hand().stack.count, 1);
            slot.click_air(
                game,
                0,
                (slot.inventory.hand().stack.item.id, 0),
                false,
                &mut vec![],
            );
            assert!(slot.eating.is_some());
            give(slot, "dried_kelp 1");
            slot.tick_food();
            assert!(slot.eating.is_none());
            consume(game, slot, 16);
            assert_eq!(slot.vitals.food_level, 14);
            assert_eq!(slot.inventory.hand().stack.count, 0);
            give(slot, "mushroom_stew");
            consume(game, slot, 32);
            assert_eq!(
                slot.inventory.hand().stack.item,
                Item::by_name("bowl").unwrap()
            );
            assert_eq!(slot.vitals.food_level, 20);
        })
    }
    #[test]
    fn food_effects_residue_and_creative() -> anyhow::Result<()> {
        with_player(|game, slot| {
            give(slot, "honey_bottle 2");
            slot.food_effect(19, 500, 1);
            consume(game, slot, 32);
            assert_eq!(slot.effects.level(19), 0.);
            assert_eq!(slot.inventory.hand().stack.count, 1);
            consume(game, slot, 32);
            assert_eq!(
                slot.inventory.hand().stack.item,
                Item::by_name("glass_bottle").unwrap()
            );
            give(slot, "enchanted_golden_apple 1");
            consume(game, slot, 32);
            assert_eq!(slot.vitals.absorption, 16.);
            assert_eq!(slot.effects.level(10), 2.);
            assert_eq!(slot.effects.level(11), 1.);
            assert_eq!(slot.effects.level(12), 1.);
            give(slot, "golden_apple 1");
            consume(game, slot, 32);
            assert_eq!(slot.vitals.absorption, 16.);
            slot.mode = GameMode::Creative;
            give(slot, "pufferfish 1");
            consume(game, slot, 32);
            assert_eq!(slot.inventory.hand().stack.count, 1);
            assert_eq!(slot.effects.level(19), 4.);
            assert_eq!(slot.effects.level(17), 3.);
            assert_eq!(slot.effects.level(9), 2.);
        })
    }
    #[test]
    fn no_inventory_space_rolls_back_bottle_and_effects() -> anyhow::Result<()> {
        with_player(|game, slot| {
            give(slot, "honey_bottle 2");
            Arc::make_mut(&mut slot.inventory)
                .apply_command(Change::parse("give", "dirt 32767").unwrap())
                .unwrap();
            slot.food_effect(19, 500, 1);
            consume(game, slot, 32);
            assert_eq!(slot.inventory.hand().stack.count, 2);
            assert_eq!(slot.effects.level(19), 2.);
        })
    }
}
