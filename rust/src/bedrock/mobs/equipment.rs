//! Supported monster equipment from the Bedrock skeleton_gear and
//! zombie_equipment loot tables. Only natural spawns roll extra armor.
use super::{roll, Animal, Item, Species, Stack};
use crate::bedrock::wire::Packet;
use serde::{Deserialize, Serialize};

const MATERIAL: [&str; 6] = [
    "leather",
    "copper",
    "golden",
    "chainmail",
    "iron",
    "diamond",
];
const SLOT: [&str; 4] = ["helmet", "chestplate", "leggings", "boots"];
const WEAPON: [&str; 3] = ["iron_spear", "iron_sword", "iron_shovel"];

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Gear {
    weapon: Option<u8>,
    material: u8,
    pieces: u8,
    sun_damage: u16,
}

impl Gear {
    pub fn valid(self, kind: Species) -> bool {
        self.weapon
            .is_none_or(|i| kind.zombie() && (i as usize) < WEAPON.len())
            && (self.material as usize) < MATERIAL.len()
            && self.pieces < 16
            && (self.pieces == 0 || kind.undead())
            && self.sun_damage < 512
    }

    pub fn roll(&mut self, kind: Species, difficulty: u8) {
        if !matches!(
            kind,
            Species::Zombie | Species::Husk | Species::Skeleton | Species::Stray
        ) {
            return;
        }
        // No regional difficulty field yet. Use a fraction of the table's
        // maximum chance according to world difficulty.
        let scale = u32::from(difficulty.min(3));
        if kind.zombie() && roll(300) < 5 * scale {
            self.weapon = Some(match roll(6) {
                0 => 0,
                1 | 2 => 1,
                _ => 2,
            });
        }
        if difficulty < 2 || roll(300) >= 15 * scale {
            return;
        }
        self.material = roll(3) as u8;
        for _ in 0..3 {
            if roll(10000) < 1087 {
                self.material += 1;
            }
        }
        self.pieces = 1;
        for i in 1..4 {
            if roll(10) >= if difficulty == 3 { 6 } else { 5 } {
                break;
            }
            self.pieces |= 1 << i;
        }
    }

    pub fn weapon(&self) -> Option<&'static str> {
        self.weapon.map(|i| WEAPON[i as usize])
    }

    pub fn armor(&self) -> [Option<Item>; 4] {
        std::array::from_fn(|i| {
            if self.pieces & (1 << i) == 0 {
                return None;
            }
            Item::by_name(&format!("{}_{}", MATERIAL[self.material as usize], SLOT[i]))
        })
    }

    pub fn mask(&self) -> u8 {
        self.pieces
    }

    pub fn protect(&self, amount: f32) -> f32 {
        if self.pieces == 0 {
            return amount;
        }
        let points: u8 = self
            .armor()
            .into_iter()
            .flatten()
            .filter_map(|i| i.armor().map(|a| a.1))
            .sum();
        amount * (1. - 0.04 * f32::from(points.min(20)))
    }

    pub fn shade(&mut self) -> bool {
        if self.pieces & 1 == 0 {
            return false;
        }
        if roll(2) == 0 {
            self.sun_damage += 1;
            let max = self.armor()[0].and_then(|i| i.armor()).map_or(1, |a| a.2);
            if self.sun_damage >= max {
                self.pieces &= !1;
                self.sun_damage = 0;
            }
        }
        true
    }

    pub fn packet(&self, id: u32) -> Packet {
        let mut packet = Packet::new(0x20);
        packet.uint(id);
        for item in self.armor() {
            item.map(|i| Stack::loose(i, 1))
                .unwrap_or_default()
                .write(&mut packet);
        }
        Stack::default().write(&mut packet);
        packet
    }
}

impl Animal {
    pub(super) fn armed_damage(&self, base: f32) -> f32 {
        let Some(name) = self.traits.gear.weapon() else {
            return base;
        };
        let points = Item::by_name(name).map_or(1., Item::attack_points);
        base + (points - 1.).max(0.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn armor_sets_protect_mobs_and_worn_helmets_break() {
        for material in 0..6 {
            let mut gear = Gear {
                material,
                pieces: 15,
                ..Gear::default()
            };
            assert!(gear
                .armor()
                .iter()
                .all(|i| i.is_some_and(|a| a.armor().is_some())));
            assert!(gear.protect(10.) < 10.);
            assert!(gear.shade());
            assert!(gear.valid(Species::Zombie) && !gear.valid(Species::Cow));
            gear.pieces = 14;
            assert!(!gear.shade());
        }
    }
}
