//! Rules adapted from PowerNukkitX BlockDefinition and Block*::getDrops.
//! The generated table uses hundredths of a hardness unit for exact fractions.
use super::{resources::Yield, Item, Kind};
use crate::bedrock::{inventory::Stack, states};
use std::{collections::HashMap, sync::LazyLock};

type Definition = (i32, &'static str, &'static str, bool, bool);
static BLOCKS: LazyLock<HashMap<&str, Definition>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../protocol/2259/pnx_blocks.json")).unwrap()
});

fn tier(name: &str) -> u8 {
    match name {
        "wooden" => 1,
        "golden" => 2,
        "stone" => 3,
        "copper" => 4,
        "iron" => 5,
        "diamond" => 6,
        "netherite" => 7,
        _ => 0,
    }
}
pub(super) fn harvest(
    name: &str,
    item: Item,
    held: Item,
) -> Option<(u16, Option<Item>, Kind, Yield)> {
    let fallback = if name.contains("_wool_") {
        "white_wool"
    } else if name.contains("_concrete_") && !name.ends_with("powder") {
        "white_concrete"
    } else if name.starts_with("hard_") && name.contains("glass") {
        "glass"
    } else if name.starts_with("colored_torch_") || name == "underwater_torch" {
        "torch"
    } else if name == "underwater_tnt" {
        "tnt"
    } else if matches!(
        name,
        "chemical_heat" | "compound_creator" | "lab_table" | "material_reducer"
    ) {
        "crafting_table"
    } else if name.starts_with("element_") {
        "stone"
    } else {
        name
    };
    let &(hardness, tool, required, hand, silk) =
        BLOCKS.get(name).or_else(|| BLOCKS.get(fallback))?;
    if hardness < 0
        || name.ends_with("command_block")
        || matches!(name, "light_block" | "structure_void" | "water" | "lava")
    {
        return None;
    }
    let shears = held.tool_kind() == Some(Kind::Shears);
    let kind = match tool {
        "axe" => Kind::Axe,
        "pickaxe" => Kind::Pickaxe,
        "shovel" => Kind::Shovel,
        "hoe" => Kind::Hoe,
        "sword" => Kind::Sword,
        "shears" => Kind::Shears,
        _ => Kind::None,
    };
    let kind = if shears && (name.ends_with("_leaves") || matches!(name, "web" | "vine")) {
        Kind::Shears
    } else {
        kind
    };
    let material = held
        .equipment_name()
        .unwrap_or("")
        .trim_start_matches("minecraft:")
        .split('_')
        .next()
        .unwrap_or("");
    let valid = (name == "web" && shears)
        || hand
        || kind == Kind::None
        || (held.tool_kind() == Some(kind) && tier(material) >= tier(required));
    let ticks = if valid {
        (hardness * 3 + 9) / 10
    } else {
        hardness
    };
    let empty = !valid
        || matches!(
            name,
            "cake" | "reinforced_deepslate" | "budding_amethyst" | "frog_spawn"
        );
    let single = silk
        && held.level("silk_touch") > 0
        && !name.contains("double_")
        && !name.ends_with("candle")
        && !name.ends_with("_slab");
    let rule = if empty || single {
        Yield::Single
    } else {
        Yield::Special
    };
    Some((ticks.max(1) as u16, (!empty).then_some(item), kind, rule))
}

fn random(n: u8) -> u8 {
    ((u64::from(getrandom::u32().unwrap_or(0)) * u64::from(n)) >> 32) as u8
}
fn loot(name: &str, count: u8) -> Vec<Stack> {
    if count == 0 {
        return vec![];
    }
    let Some(item) = Item::by_name(name) else {
        return vec![];
    };
    vec![Stack::loose(item, count.min(item.limit()))]
}

pub(super) fn drops(id: i32, product: Option<Item>, held: Item) -> Vec<Stack> {
    let Some(item) = product else { return vec![] };
    let Some((_, name)) = Item::by_block(id) else {
        return vec![];
    };
    let f = held.level("fortune").min(3);
    let shears = held.tool_kind() == Some(Kind::Shears);
    let own = |n| vec![Stack::loose(item, n)];
    let bonus = || random(f + 1);
    let age = states::number(id, "growth").unwrap_or(0);
    match name {
        "wheat" | "beetroot" | "carrots" | "potatoes" if age == 7 => {
            let seeds = (0..3).filter(|_| random(7) < 4).count() as u8;
            let mut result = match name {
                "wheat" => loot("wheat", 1),
                "beetroot" => loot("beetroot", 1),
                _ => own(2 + seeds),
            };
            match name {
                "wheat" => result.extend(loot("wheat_seeds", seeds)),
                "beetroot" => result.extend(loot("beetroot_seeds", 1 + seeds)),
                "potatoes" if random(5) == 0 => result.extend(loot("poisonous_potato", 1)),
                _ => {}
            }
            result
        }
        "sweet_berry_bush" => match age {
            0 | 1 => vec![],
            _ => own(1 + random(2) + u8::from(age >= 3)),
        },
        "nether_wart" if states::number(id, "age") == Some(3) => own(2 + random(3)),
        "cocoa" if states::number(id, "age") == Some(2) => own(3),
        "gravel" if random([10, 7, 4, 1][f as usize]) == 0 => loot("flint", 1),
        "deepslate" => loot("cobbled_deepslate", 1),
        "bookshelf" => loot("book", 3),
        "clay" => loot("clay_ball", 4),
        "melon_block" => loot("melon_slice", (3 + random(5) + bonus()).min(9)),
        "glowstone" => loot("glowstone_dust", (2 + random(3) + bonus()).min(4)),
        "sea_lantern" => loot("prismarine_crystals", (2 + random(2) + bonus()).min(5)),
        "campfire" => loot("charcoal", 2),
        "soul_campfire" => loot("soul_soil", 1),
        "snow" => loot("snowball", 4),
        "snow_layer" => loot(
            "snowball",
            1 + states::number(id, "height").unwrap_or(0) / 2,
        ),
        "amethyst_cluster" => loot(
            "amethyst_shard",
            if held.tool_kind() == Some(Kind::Pickaxe) {
                4 * random(f + 2).max(1)
            } else {
                2
            },
        ),
        "web" if held.tool_kind() == Some(Kind::Sword) => loot("string", 1),
        "web" | "vine" | "deadbush" | "short_grass" | "fern" | "tall_grass" | "large_fern"
            if shears =>
        {
            own(1)
        }
        "deadbush" => loot("stick", random(3)),
        "short_grass" | "tall_grass" | "fern" | "large_fern" if random(8) == 0 => {
            loot("wheat_seeds", 1 + random(2 * f + 1))
        }
        "ice" | "blue_ice" | "packed_ice" | "frosted_ice" | "web" | "vine" | "short_grass"
        | "fern" | "tall_grass" | "large_fern" | "tinted_glass_pane" => vec![],
        _ if name.ends_with("_leaves") && !shears => {
            let tree = name.trim_end_matches("_leaves");
            let mut drops = vec![];
            if random([20, 16, 12, 10][f as usize]) == 0 {
                drops.extend(loot(&format!("{tree}_sapling"), 1));
            }
            if matches!(tree, "oak" | "dark_oak") && random([200, 180, 160, 120][f as usize]) == 0 {
                drops.extend(loot("apple", 1));
            }
            if random([50, 45, 40, 30][f as usize]) == 0 {
                drops.extend(loot("stick", 1 + random(2)));
            }
            drops
        }
        _ if name.ends_with("glass") && name != "tinted_glass"
            || name.ends_with("glass_pane")
            || name.ends_with("_amethyst_bud") =>
        {
            vec![]
        }
        _ if name.contains("double_") && name.ends_with("_slab") => own(2),
        _ if name.ends_with("candle") => own(1 + states::number(id, "candles").unwrap_or_default()),
        _ => own(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::{Change, Inventory};
    fn item(name: &str) -> Item {
        Item::by_name(name).unwrap()
    }
    #[test]
    fn catalog_harvest_and_special_drops() {
        assert_eq!(BLOCKS.len(), 1242);
        let mut inv = Inventory::default();
        inv.apply_command(Change::parse("give", "diamond_pickaxe").unwrap())
            .unwrap();
        inv.apply_command(Change::parse("enchant", "fortune 3").unwrap())
            .unwrap();
        let pick = inv.hand().stack.item;
        let mine = |name: &str, tool: Item| {
            let block = item(name);
            harvest(name, block, tool).unwrap()
        };
        assert_eq!(mine("cobbled_deepslate", item("iron_axe")).1, None);
        assert_eq!(
            mine("cobbled_deepslate", pick).1,
            Some(item("cobbled_deepslate"))
        );
        assert_eq!(mine("oak_fence", item("iron_axe")).2, Kind::Axe);
        assert_eq!(mine("glass", pick).0, 9);
        for (name, product, n) in [
            ("gravel", "flint", 1),
            ("bookshelf", "book", 3),
            ("clay", "clay_ball", 4),
            ("deepslate", "cobbled_deepslate", 1),
        ] {
            let block = item(name);
            let result = drops(block.block as i32, Some(block), pick);
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].item, item(product));
            assert_eq!(result[0].count, n);
        }
        assert!(drops(item("glass").block as i32, Some(item("glass")), pick).is_empty());
        inv.apply_command(Change::parse("enchant", "silk_touch").unwrap())
            .unwrap();
        assert!(matches!(
            mine("glass", inv.hand().stack.item).3,
            Yield::Single
        ));
        let id = states::set(states::first("wheat").unwrap(), "growth", 7).unwrap();
        assert_eq!(
            drops(id, Some(item("wheat_seeds")), pick)[0].item,
            item("wheat")
        );
    }
}
