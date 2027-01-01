//! Armor slots, offhand and the observer equipment packets.
use super::super::vitals::Cause;
use super::{Inventory, Item, Packet, Stack, ARMOR, OFFHAND};
use std::{collections::HashMap, sync::LazyLock};

// (slot, defense, maximum durability) from VanillaItemsInputs.php.
type Armor = (usize, u8, u16);
pub(super) static ARMOR_TYPES: LazyLock<HashMap<i16, Armor>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../protocol/2259/armor.json")).unwrap()
});

impl Item {
    pub(in crate::bedrock) fn armor(self) -> Option<Armor> {
        ARMOR_TYPES.get(&self.id).copied()
    }
    // VanillaArmorMaterialsInputs. Turtle shells use the generic sound.
    pub(crate) fn equip_sound(self) -> &'static str {
        let material = self
            .equipment_name()
            .and_then(|name| name.strip_prefix("minecraft:"))
            .and_then(|name| name.split_once('_'))
            .map(|(prefix, _)| prefix);
        match material {
            Some("chainmail") => "armor.equip_chain",
            Some("leather") => "armor.equip_leather",
            Some("copper") => "armor.equip_copper",
            Some("iron") => "armor.equip_iron",
            Some("golden") => "armor.equip_gold",
            Some("diamond") => "armor.equip_diamond",
            Some("netherite") => "armor.equip_netherite",
            _ => "armor.equip_generic",
        }
    }
    fn totem(self) -> bool {
        self.equipment_name() == Some("minecraft:totem_of_undying")
    }
}

impl Stack {
    pub(super) fn fits(&self, index: usize) -> bool {
        self.count == 0
            || match index {
                ARMOR..OFFHAND => self.item.armor().is_some_and(|a| a.0 == index - ARMOR),
                OFFHAND => self.item.totem() || self.item.identifier() == Some("arrow"),
                _ => true,
            }
    }
    fn write_legacy(&self, p: &mut Packet) {
        if self.count == 0 {
            Self::default()
        } else {
            Self::loose(self.item, self.count)
        }
        .write(p)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Worn {
    armor: [Stack; 4],
    offhand: Stack,
}
impl Worn {
    pub fn sync(&self, old: Self, actor: u32, out: &mut Vec<Packet>) {
        if self.armor != old.armor {
            let mut p = Packet::new(0x20);
            p.uint(actor);
            for stack in &self.armor {
                stack.write_legacy(&mut p);
            }
            Stack::default().write(&mut p); // body slot
            out.push(p);
        }
        if self.offhand != old.offhand {
            let mut p = Packet::new(0x1f);
            p.uint(actor);
            self.offhand.write_legacy(&mut p);
            p.raw(&[0, 0, 119]);
            out.push(p);
        }
    }
}

impl Inventory {
    pub(crate) fn worn(&self) -> Worn {
        Worn {
            armor: std::array::from_fn(|i| self.slots[ARMOR + i].clone()),
            offhand: self.slots[OFFHAND].clone(),
        }
    }
    pub(crate) fn equip_held(&mut self, selected: i32, item: i16) -> bool {
        let hand = self.hand();
        if i32::from(hand.slot) != selected || hand.stack.item.id != item {
            return false;
        }
        let Some((slot, ..)) = hand.stack.item.armor() else {
            return false;
        };
        self.slots.swap(hand.slot as usize, ARMOR + slot);
        self.slots[hand.slot as usize].request = 0;
        self.slots[ARMOR + slot].request = 0;
        true
    }
    pub(crate) fn consume_totem(&mut self) -> bool {
        for index in [self.selected as usize, OFFHAND] {
            if self.slots[index].item.totem() {
                self.slots[index] = Stack::default();
                return true;
            }
        }
        false
    }
    pub(in crate::bedrock) fn armor_count(&self) -> usize {
        self.slots[ARMOR..OFFHAND]
            .iter()
            .filter(|s| s.count != 0)
            .count()
    }
    pub(crate) fn defense(&self) -> u8 {
        self.slots[ARMOR..OFFHAND]
            .iter()
            .filter_map(|s| s.item.armor())
            .map(|a| a.1)
            .sum()
    }
    pub(crate) fn fire_protection(&self) -> u8 {
        self.slots[ARMOR..OFFHAND]
            .iter()
            .map(|stack| stack.item.level("fire_protection"))
            .max()
            .unwrap_or(0)
    }
    pub(in crate::bedrock) fn protection(&self, cause: Cause) -> f32 {
        let factor = |level: u8, scale: f32| {
            if level == 0 {
                0
            } else {
                ((6. + f32::from(level).powi(2)) * scale / 3.).floor() as u32
            }
        };
        let mut total = 0;
        for s in &self.slots[ARMOR..OFFHAND] {
            if s.count == 0 {
                continue;
            }
            total += factor(s.item.level("protection"), 0.75);
            if cause == Cause::Projectile {
                total += factor(s.item.level("projectile_protection"), 1.5);
            }
            if cause == Cause::Explosion {
                total += factor(s.item.level("blast_protection"), 1.5);
            }
            if matches!(cause, Cause::FireTick | Cause::Lava) {
                total += factor(s.item.level("fire_protection"), 1.25);
            }
            if cause == Cause::Fall {
                total += factor(s.item.level("feather_falling"), 2.5);
            }
        }
        if total == 0 {
            return 0.;
        }
        let percent = 50 + getrandom::u32().unwrap_or(0) % 51;
        (total.min(25) * percent).div_ceil(100).min(20) as f32 * 0.04
    }
    pub(crate) fn wear_armor(&mut self, damage: f32) {
        for s in &mut self.slots[ARMOR..OFFHAND] {
            let Some((_, _, max)) = s.item.armor() else {
                continue;
            };
            let cost = ((damage / 4.) as u16).clamp(1, max);
            wear_piece(s, cost, max);
        }
    }

    pub(crate) fn has_thorns(&self) -> bool {
        self.slots[ARMOR..OFFHAND]
            .iter()
            .any(|s| s.item.level("thorns") != 0)
    }

    // Living::applyPostDamageEffects rolls independently for each surviving
    // armor piece. Even a failed roll costs one extra durability.
    pub(crate) fn thorns(&mut self, mut roll: impl FnMut(u32) -> u32) -> u16 {
        let mut reflected = 0;
        for s in &mut self.slots[ARMOR..OFFHAND] {
            let level = s.item.level("thorns");
            if level == 0 {
                continue;
            }
            let Some((_, _, max)) = s.item.armor() else {
                continue;
            };
            let triggered = roll(100) < u32::from(level) * 15;
            if triggered {
                reflected += 1 + roll(4) as u16;
            }
            wear_piece(s, if triggered { 3 } else { 1 }, max);
        }
        reflected
    }
}

fn wear_piece(s: &mut Stack, cost: u16, max: u16) {
    let level = u32::from(s.item.level("unbreaking"));
    let wear = if level == 0 {
        cost
    } else {
        (0..cost)
            .filter(|_| {
                getrandom::u32().unwrap_or(0) % 100 < 60
                    || getrandom::u32().unwrap_or(0) <= u32::MAX / (level + 1)
            })
            .count() as u16
    };
    s.item.damage += wear;
    s.request = 0;
    if s.item.damage >= max {
        *s = Stack::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{
        inventory::{Action, Change, Request, Slot},
        Game, Player,
    };
    use crate::config::Settings;
    use std::sync::Arc;

    #[test]
    fn equip_sounds_follow_material() {
        for (material, suffix) in [
            ("leather", "leather"),
            ("golden", "gold"),
            ("chainmail", "chain"),
            ("copper", "copper"),
            ("iron", "iron"),
            ("diamond", "diamond"),
            ("netherite", "netherite"),
            ("turtle", "generic"),
        ] {
            let item = Item::by_name(&format!("{material}_helmet")).unwrap();
            assert_eq!(item.equip_sound(), format!("armor.equip_{suffix}"));
        }
    }

    fn give(inv: &mut Inventory, name: &str) {
        assert_eq!(
            inv.apply_command(Change::parse("give", name).unwrap()),
            Ok(("Gave", 1))
        );
    }
    fn transfer(inv: &mut Inventory, container: u8, slot: u8) -> bool {
        let source = Slot {
            container: 12,
            slot: 0,
            expected: inv.hand().stack.id,
        };
        let dest = Slot {
            container,
            slot,
            expected: 0,
        };
        inv.apply(
            &Request {
                id: -1,
                actions: vec![Action::Transfer(1, source, dest)],
            },
            false,
        )
        .is_ok()
    }
    #[test]
    fn thorns_chance_and_wear_are_per_piece() {
        let mut inv = Inventory::default();
        for (slot, name) in ["diamond_helmet", "diamond_chestplate"]
            .into_iter()
            .enumerate()
        {
            give(&mut inv, name);
            inv.apply_command(Change::parse("enchant", "thorns 2").unwrap())
                .unwrap();
            assert!(transfer(&mut inv, 6, slot as u8));
        }
        let mut draws = [29, 2, 30].into_iter();
        assert_eq!(inv.thorns(|_| draws.next().unwrap()), 3);
        assert_eq!(inv.slots[ARMOR].item.damage, 3);
        assert_eq!(inv.slots[ARMOR + 1].item.damage, 1);
        assert_eq!(inv.thorns(|_| 0), 2);
    }

    #[test]
    fn equipment_validation_sync_and_storage() -> anyhow::Result<()> {
        let mut inv = Inventory::default();
        give(&mut inv, "diamond_helmet");
        let before = inv.slots.clone();
        assert!(!transfer(&mut inv, 6, 2));
        assert!(!transfer(&mut inv, 34, 0));
        assert_eq!(before, inv.slots);
        assert!(transfer(&mut inv, 6, 0));
        for piece in ["diamond_chestplate", "diamond_leggings", "diamond_boots"] {
            give(&mut inv, piece);
            let id = inv.hand().stack.item.id;
            assert!(!inv.equip_held(1, id));
            assert!(!inv.equip_held(0, id + 1));
            assert!(inv.equip_held(0, id));
        }
        assert_eq!(inv.defense(), 20);
        inv.wear_armor(8.);
        assert!(inv.slots[ARMOR..OFFHAND].iter().all(|s| s.item.damage == 2));
        give(&mut inv, "totem_of_undying");
        assert!(transfer(&mut inv, 34, 119));
        let mut out = vec![];
        inv.worn().sync(Default::default(), 7, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(&out[0].0[..2], &[0x20, 7]);
        assert_eq!(&out[1].0[..2], &[0x1f, 7]);
        assert_eq!(out[1].0.last(), Some(&119));
        inv.worn().sync(inv.worn(), 7, &mut out);
        assert_eq!(out.len(), 2);
        let (selected, saved, offhand) = inv.save()?;
        let raw = fastnbt::to_bytes(&offhand.unwrap())?;
        let tag: fastnbt::Value = fastnbt::from_bytes(&raw)?;
        assert!(matches!(tag,fastnbt::Value::Compound(tags) if !tags.contains_key("Slot")));
        let mut restored = Inventory::restore(selected, saved, Some(fastnbt::from_bytes(&raw)?))?;
        assert_eq!(restored.defense(), 20);
        assert_eq!(restored.slots[ARMOR].item.damage, 2);
        assert!(restored.consume_totem());
        assert!(!restored.consume_totem());
        assert_eq!(restored.take_on_death().len(), 4);
        assert_eq!(restored.defense(), 0);
        Ok(())
    }
    #[test]
    fn armor_mitigates_attacks_but_not_falls_and_totem_interrupts_fatal_poison(
    ) -> anyhow::Result<()> {
        let game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Tester".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        {
            let mut players = game.players.lock().unwrap();
            let slot = players.get_mut(&player.uuid).unwrap();
            slot.active = true;
            let inv = Arc::make_mut(&mut slot.inventory);
            give(inv, "diamond_chestplate");
            assert!(transfer(inv, 6, 1));
            // A lethal hit leaves the original durability on the item that
            // will be dropped. Only a surviving player pays armor wear.
            let mut victim = slot.clone();
            assert!(victim.hurt(100., Cause::Melee));
            assert_eq!(victim.vitals.health, 0.);
            assert_eq!(victim.inventory.slots[ARMOR + 1].item.damage, 0);

            let inv = Arc::make_mut(&mut slot.inventory);
            give(inv, "totem_of_undying");
            assert!(transfer(inv, 34, 0));
            assert!(slot.hurt(10., Cause::Melee));
            assert!((slot.vitals.health - 13.2).abs() < 0.001);
            slot.damage.cooldown = 0;
            assert!(slot.hurt(10., Cause::Fall));
            assert!((slot.vitals.health - 3.2).abs() < 0.001);
            assert_eq!(slot.inventory.slots[ARMOR + 1].item.damage, 2);
            slot.damage.cooldown = 0;
            slot.vitals.health = 1.;
        }
        for effect in ["fatal_poison 5", "strength", "weakness", "haste", "hunger"] {
            assert!(game
                .targeted(None, "effect", &format!("Tester {effect}"))
                .contains("Applied"));
        }
        let mut players = game.players.lock().unwrap();
        let slot = players.get_mut(&player.uuid).unwrap();
        slot.tick_effects();
        assert_eq!(slot.damage.totems, 1);
        assert_eq!(slot.vitals.health, 1.);
        assert_eq!(slot.vitals.absorption, 8.);
        assert_eq!(slot.effects.level(25), 0.);
        for id in [10, 12, 22] {
            assert_eq!(slot.effects.level(id), 2.);
        }
        assert_eq!(slot.inventory.slots[OFFHAND].count, 0);
        give(Arc::make_mut(&mut slot.inventory), "totem_of_undying");
        slot.damage.cooldown = 0;
        assert!(slot.hurt(100., Cause::Void));
        assert_eq!(slot.vitals.health, 0.);
        assert_eq!(slot.inventory.hand().stack.count, 1);
        Ok(())
    }
}
