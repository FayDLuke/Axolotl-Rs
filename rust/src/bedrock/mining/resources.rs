//! Harvest requirements and drops adapted from PowerNukkitX 9ac06e126.
//! See rust/POWERNUKKITX.md for the block classes and attribution.
use super::Item;
use crate::bedrock::{block_use, inventory::Stack};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Wood,
    Stone,
    Iron,
    Diamond,
}

// Gold mines quickly but cannot harvest stone-tier ores. Copper meets
// stone requirements, and netherite meets diamond requirements.
fn pickaxe(item: Item) -> Option<Tier> {
    match item.equipment_name()? {
        "minecraft:wooden_pickaxe" | "minecraft:golden_pickaxe" => Some(Tier::Wood),
        "minecraft:stone_pickaxe" | "minecraft:copper_pickaxe" => Some(Tier::Stone),
        "minecraft:iron_pickaxe" => Some(Tier::Iron),
        "minecraft:diamond_pickaxe" | "minecraft:netherite_pickaxe" => Some(Tier::Diamond),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Yield {
    Single,
    Special,
    Obsidian,
    Raw(u8),
    Coal,
    Gem,
    Lapis,
    Redstone,
    Quartz,
    Nuggets,
}

impl Yield {
    // The callback samples an inclusive range, including for NukkitRandom.
    fn roll(self, fortune: u8, mut random: impl FnMut(u8, u8) -> u8) -> (u8, u8) {
        let f = fortune.min(3);
        let bonus = |n: u8| n.max(1);
        match self {
            Self::Special => unreachable!("handled by catalog::drops"),
            Self::Single => (1, 0),
            Self::Obsidian => (8, 0),
            Self::Raw(n) => (random(1, n) + random(0, n * f), 0),
            Self::Coal => (1 + random(0, f), random(0, 2)),
            Self::Gem => (bonus(random(0, f + 1)), random(3, 7)),
            Self::Lapis => (random(4, 8) * bonus(random(0, f + 1)), random(2, 5)),
            Self::Redstone => (random(4, 5) + random(0, f), random(1, 5)),
            Self::Quartz => (bonus(random(0, f + 1)), random(1, 5)),
            Self::Nuggets => {
                let base = random(2, 6);
                let factor = match f {
                    1 if random(0, 2) == 0 => 2,
                    2 if random(0, 1) == 0 => random(2, 3),
                    3 if random(0, 4) < 3 => random(2, 4),
                    _ => 1,
                };
                (base * factor, 0)
            }
        }
    }

    pub(super) fn drops(self, product: Option<Item>, held: Item) -> (Option<Stack>, i32) {
        let Some(item) = product else {
            return (None, 0);
        };
        let (count, xp) = self.roll(held.level("fortune"), |min, max| {
            if min == max {
                return min;
            }
            let n = u64::from(getrandom::u32().unwrap_or(0));
            min + ((n * u64::from(max - min + 1)) >> 32) as u8
        });
        (Some(Stack::loose(item, count)), i32::from(xp))
    }
}

// Hardness is in tenths, so a harvestable block takes 3 * hardness
// ticks with speed 1. A tool below the required tier gets no loot or XP.
pub(super) fn harvest(name: &str, block: Item, held: Item) -> Option<(u16, Option<Item>, Yield)> {
    use Tier::*;
    use Yield::*;
    let ore = name.strip_prefix("deepslate_").unwrap_or(name);
    let hardness = if ore == name { 30 } else { 45 };
    let (hardness, tier, product, rule) = match ore {
        "coal_ore" => (hardness, Wood, "coal", Coal),
        "copper_ore" => (hardness, Stone, "raw_copper", Raw(3)),
        "iron_ore" => (hardness, Stone, "raw_iron", Raw(1)),
        "gold_ore" => (hardness, Iron, "raw_gold", Raw(1)),
        "lapis_ore" => (hardness, Stone, "lapis_lazuli", Lapis),
        "redstone_ore" => (hardness, Iron, "redstone", Redstone),
        "diamond_ore" => (hardness, Iron, "diamond", Gem),
        "emerald_ore" => (hardness, Iron, "emerald", Gem),
        "quartz_ore" => (30, Wood, "quartz", Quartz),
        "nether_gold_ore" => (30, Wood, "gold_nugget", Nuggets),
        "ender_chest" => (225, Wood, "obsidian", Obsidian),
        _ => {
            let (hardness, tier) = match name {
                "coal_block" | "redstone_block" => (50, Wood),
                "quartz_block" => (8, Wood),
                "lapis_block" => (30, Stone),
                "iron_block" | "raw_iron_block" | "raw_copper_block" => (50, Stone),
                "gold_block" => (30, Iron),
                "diamond_block" | "emerald_block" | "raw_gold_block" => (50, Iron),
                "ancient_debris" => (300, Diamond),
                "obsidian" => (350, Diamond),
                "crying_obsidian" | "netherite_block" => (500, Diamond),
                _ if block_use::is_copper(name) => (30, Stone),
                _ => return None,
            };
            (hardness, tier, name, Single)
        }
    };
    if pickaxe(held) < Some(tier) {
        return Some((hardness * 10, None, Single));
    }
    if product == name || held.level("silk_touch") > 0 {
        return Some((hardness * 3, Some(block), Single));
    }
    Some((hardness * 3, Some(Item::by_name(product)?), rule))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::{Change, Inventory};

    fn item(name: &str) -> Item {
        Item::by_name(name).unwrap()
    }

    #[test]
    fn ore_tiers_and_states() {
        for (ore, product, required) in [
            ("coal_ore", "coal", 0),
            ("copper_ore", "raw_copper", 1),
            ("iron_ore", "raw_iron", 1),
            ("gold_ore", "raw_gold", 2),
            ("lapis_ore", "lapis_lazuli", 1),
            ("redstone_ore", "redstone", 2),
            ("diamond_ore", "diamond", 2),
            ("emerald_ore", "emerald", 2),
            ("quartz_ore", "quartz", 0),
            ("nether_gold_ore", "gold_nugget", 0),
            ("ancient_debris", "ancient_debris", 3),
            ("obsidian", "obsidian", 3),
            ("ender_chest", "obsidian", 0),
        ] {
            for prefix in ["", "deepslate_"] {
                let name = format!("{prefix}{ore}");
                let Some(block) = Item::by_name(&name) else {
                    assert!(
                        !prefix.is_empty()
                            && matches!(
                                ore,
                                "quartz_ore"
                                    | "nether_gold_ore"
                                    | "ancient_debris"
                                    | "obsidian"
                                    | "ender_chest"
                            )
                    );
                    continue;
                };
                assert_eq!(Item::by_block(block.block as i32).unwrap().1, name);
                for (tool, tier) in [
                    ("diamond_axe", -1),
                    ("wooden_pickaxe", 0),
                    ("golden_pickaxe", 0),
                    ("stone_pickaxe", 1),
                    ("copper_pickaxe", 1),
                    ("iron_pickaxe", 2),
                    ("diamond_pickaxe", 3),
                    ("netherite_pickaxe", 3),
                ] {
                    let (ticks, drop, rule) = harvest(&name, block, item(tool)).unwrap();
                    if tier >= required {
                        assert_eq!(drop, Some(item(product)), "{name}, {tool}");
                        if !prefix.is_empty() {
                            assert_eq!(ticks, 135);
                        }
                        if ore == "ender_chest" {
                            assert_eq!(rule.roll(0, u8::min), (8, 0));
                        }
                    } else {
                        assert_eq!(drop, None, "{name}, {tool}");
                        assert_eq!(rule.drops(drop, item(tool)).1, 0);
                    }
                }
            }
        }
    }

    #[test]
    fn fortune_bounds_and_silk_precedence() {
        use Yield::*;
        for (rule, min, max, fortune_max) in [
            (Raw(1), (1, 0), (1, 0), (4, 0)),
            (Raw(3), (1, 0), (3, 0), (12, 0)),
            (Coal, (1, 0), (1, 2), (4, 2)),
            (Gem, (1, 3), (1, 7), (4, 7)),
            (Lapis, (4, 2), (8, 5), (32, 5)),
            (Quartz, (1, 1), (1, 5), (4, 5)),
            (Redstone, (4, 1), (5, 5), (8, 5)),
        ] {
            assert_eq!(rule.roll(0, u8::min), min);
            assert_eq!(rule.roll(0, u8::max), max);
            assert_eq!(rule.roll(3, u8::max), fortune_max);
        }
        let mut sequence = [6, 2, 4].into_iter();
        assert_eq!(Nuggets.roll(3, |_, _| sequence.next().unwrap()), (24, 0));
        let mut inv = Inventory::default();
        for (cmd, args) in [
            ("give", "iron_pickaxe"),
            ("enchant", "fortune 3"),
            ("enchant", "silk_touch"),
        ] {
            inv.apply_command(Change::parse(cmd, args).unwrap())
                .unwrap();
        }
        let held = inv.hand().stack.item;
        for name in ["diamond_ore", "deepslate_lapis_ore", "ender_chest"] {
            let block = item(name);
            let (_, drop, rule) = harvest(name, block, held).unwrap();
            assert_eq!(drop, Some(block));
            assert_eq!(rule.roll(3, u8::max), (1, 0));
        }
        assert_eq!(harvest("obsidian", item("obsidian"), held).unwrap().1, None);
    }
}
