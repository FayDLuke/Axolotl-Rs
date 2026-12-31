//! PotionTypeIds in save/network order. Effects follow PotionType::getEffects().
use super::Item;

// Bedrock effect ID, duration in ticks and zero-based amplifier.
type Effect = (i8, i32, u8);
const POTIONS: &[(&str, &[Effect])] = &[
    ("water_potion", &[]),
    ("mundane_potion", &[]),
    ("long_mundane_potion", &[]),
    ("thick_potion", &[]),
    ("awkward_potion", &[]),
    ("night_vision_potion", &[(16, 3600, 0)]),
    ("long_night_vision_potion", &[(16, 9600, 0)]),
    ("invisibility_potion", &[(14, 3600, 0)]),
    ("long_invisibility_potion", &[(14, 9600, 0)]),
    ("leaping_potion", &[(8, 3600, 0)]),
    ("long_leaping_potion", &[(8, 9600, 0)]),
    ("strong_leaping_potion", &[(8, 1800, 1)]),
    ("fire_resistance_potion", &[(12, 3600, 0)]),
    ("long_fire_resistance_potion", &[(12, 9600, 0)]),
    ("swiftness_potion", &[(1, 3600, 0)]),
    ("long_swiftness_potion", &[(1, 9600, 0)]),
    ("strong_swiftness_potion", &[(1, 1800, 1)]),
    ("slowness_potion", &[(2, 1800, 0)]),
    ("long_slowness_potion", &[(2, 4800, 0)]),
    ("water_breathing_potion", &[(13, 3600, 0)]),
    ("long_water_breathing_potion", &[(13, 9600, 0)]),
    ("healing_potion", &[(6, 1, 0)]),
    ("strong_healing_potion", &[(6, 1, 1)]),
    ("harming_potion", &[(7, 1, 0)]),
    ("strong_harming_potion", &[(7, 1, 1)]),
    ("poison_potion", &[(19, 900, 0)]),
    ("long_poison_potion", &[(19, 2400, 0)]),
    ("strong_poison_potion", &[(19, 440, 1)]),
    ("regeneration_potion", &[(10, 900, 0)]),
    ("long_regeneration_potion", &[(10, 2400, 0)]),
    ("strong_regeneration_potion", &[(10, 440, 1)]),
    ("strength_potion", &[(5, 3600, 0)]),
    ("long_strength_potion", &[(5, 9600, 0)]),
    ("strong_strength_potion", &[(5, 1800, 1)]),
    ("weakness_potion", &[(18, 1800, 0)]),
    ("long_weakness_potion", &[(18, 4800, 0)]),
    ("wither_potion", &[(20, 800, 1)]),
    ("turtle_master_potion", &[(2, 400, 3), (11, 400, 2)]),
    ("long_turtle_master_potion", &[(2, 800, 3), (11, 800, 2)]),
    ("strong_turtle_master_potion", &[(2, 400, 5), (11, 400, 3)]),
    // Both Slow Falling variants have empty effect lists in upstream PHP.
    ("slow_falling_potion", &[]),
    ("long_slow_falling_potion", &[]),
    ("strong_slowness_potion", &[(2, 400, 3)]),
];

impl Item {
    pub(super) fn potion(name: &str) -> Option<Self> {
        let (base, name) = if let Some(alias) = name.strip_prefix("splash_") {
            ("splash_potion", alias)
        } else {
            ("potion", name)
        };
        let meta = POTIONS.iter().position(|(alias, _)| *alias == name)?;
        Some(Self {
            meta: meta as u8,
            ..Self::vanilla(&format!("minecraft:{base}"))?
        })
    }

    pub(in crate::bedrock) fn potion_effects(self) -> Option<&'static [Effect]> {
        if self.equipment_name() != Some("minecraft:potion") {
            return None;
        }
        Self::effects_for(self.meta)
    }
    pub(in crate::bedrock) fn effects_for(meta: u8) -> Option<&'static [Effect]> {
        POTIONS.get(usize::from(meta)).map(|(_, effects)| *effects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::{Change, Inventory, CATALOG};

    #[test]
    fn all_potion_aliases_match_creative_and_round_trip() -> anyhow::Result<()> {
        let water = Item::by_name("potion").unwrap();
        assert_eq!(Item::by_name("water_potion"), Some(water));
        assert_eq!(
            CATALOG.iter().filter(|item| item.id == water.id).count(),
            49
        );
        for (meta, (alias, _)) in POTIONS.iter().enumerate() {
            let item = Item::by_name(alias).unwrap();
            assert_eq!(item.meta as usize, meta);
            assert_eq!(item.limit(), 1);
            assert!(CATALOG.contains(&item));
            let mut inv = Inventory::default();
            inv.apply_command(Change::Give(item, 1)).unwrap();
            let (selected, stacks, offhand) = inv.save()?;
            let restored = Inventory::restore(selected, stacks, offhand)?;
            assert_eq!(restored.hand().stack.item, item);
        }
        Ok(())
    }

    #[test]
    fn clear_matches_only_the_requested_potion() {
        let mut inv = Inventory::default();
        for alias in ["healing_potion", "minecraft:strong_healing_potion"] {
            inv.apply_command(Change::parse("give", alias).unwrap())
                .unwrap();
        }
        let clear = Change::parse("clear", "strong_healing_potion").unwrap();
        assert_eq!(inv.apply_command(clear).unwrap().1, 1);
        assert_eq!(
            inv.hand().stack.item,
            Item::by_name("healing_potion").unwrap()
        );
        assert!(Item::by_name("healing_splash_potion").is_none());
    }
}
