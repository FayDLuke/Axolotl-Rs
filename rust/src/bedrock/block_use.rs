//! Clicked-block interactions adapted from PowerNukkitX. See POWERNUKKITX.md.
pub(super) mod active;
use super::{
    inventory::{Change, Item, Kind},
    wire::Packet,
    world::AIR,
    world_event::Kind as Event,
    Game, Pos, Slot,
};
use crate::config::GameMode;
use std::sync::Arc;

pub(super) fn is_wood(name: &str) -> bool {
    let base = name.strip_prefix("stripped_").unwrap_or(name);
    base.ends_with("_log")
        || base.ends_with("_wood")
        || base.ends_with("_hyphae")
        || matches!(base, "crimson_stem" | "warped_stem" | "bamboo_block")
}

pub(super) const STAGES: [&str; 4] = ["", "exposed_", "weathered_", "oxidized_"];

// Only handle families whose state can be replaced without losing facing,
// half-block selection, or a container inventory.
pub(super) fn copper(name: &str) -> Option<(bool, usize, &str)> {
    if name == "copper_block" {
        return Some((false, 0, "copper"));
    }
    let base = name.strip_prefix("waxed_").unwrap_or(name);
    let (stage, family) = STAGES
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, prefix)| base.strip_prefix(prefix).map(|rest| (i, rest)))?;
    matches!(
        family,
        "copper"
            | "cut_copper"
            | "chiseled_copper"
            | "copper_grate"
            | "copper_bulb"
            | "cut_copper_stairs"
            | "cut_copper_slab"
            | "copper_bars"
            | "copper_lantern"
            | "copper_chain"
            | "copper_trapdoor"
    )
    .then_some((base != name, stage, family))
}

pub(super) fn is_copper(name: &str) -> bool {
    copper(name).is_some()
}

#[derive(Clone, Copy)]
enum Action {
    Till,
    Strip,
    Mud,
    Wax,
    Unwax,
    Scrape,
}

fn transform(name: &str, held: Item) -> Option<(i32, Action)> {
    let tool = held.tool_kind();
    let dirt = matches!(name, "dirt" | "coarse_dirt");
    let soil = dirt || name == "grass_block";
    let (target, action) = match tool {
        Some(Kind::Hoe) if soil || name == "grass_path" => {
            (Item::by_name("farmland")?, Action::Till)
        }
        Some(Kind::Shovel) if soil => (Item::by_name("grass_path")?, Action::Till),
        Some(Kind::Axe) if is_wood(name) && !name.starts_with("stripped_") => {
            (Item::by_name(&format!("stripped_{name}"))?, Action::Strip)
        }
        None if dirt && held.equipment_name() == Some("minecraft:potion") && held.meta == 0 => {
            (Item::by_name("mud")?, Action::Mud)
        }
        _ => {
            let (waxed, stage, family) = copper(name)?;
            let (prefix, next, action) = match tool {
                Some(Kind::Axe) if waxed => ("", stage, Action::Unwax),
                Some(Kind::Axe) if stage > 0 => ("", stage - 1, Action::Scrape),
                None if !waxed && held.equipment_name() == Some("minecraft:honeycomb") => {
                    ("waxed_", stage, Action::Wax)
                }
                _ => return None,
            };
            let target = if prefix.is_empty() && next == 0 && family == "copper" {
                Item::by_name("copper_block")?
            } else {
                Item::by_name(&format!("{prefix}{}{family}", STAGES[next]))?
            };
            (target, action)
        }
    };
    (target.block != 0).then_some((target.block as i32, action))
}

impl Slot {
    // Return true even on a veto so the same click cannot place another block.
    pub(super) fn use_on_block(&mut self, game: &Game, pos: Pos, out: &mut Vec<Packet>) -> bool {
        let hand = self.inventory.hand();
        if hand.stack.count == 0 || !matches!(self.mode, GameMode::Survival | GameMode::Creative) {
            return false;
        }
        let old = game.terrain.get(pos);
        let Some((new, action)) =
            Item::by_block(old).and_then(|(_, name)| transform(name, hand.stack.item))
        else {
            return false;
        };
        let new = super::states::name(new)
            .and_then(|name| super::states::counterpart(old, name))
            .unwrap_or(new);
        let [x, y, z] = pos;
        let survival = self.mode == GameMode::Survival;
        // Reserve space for the glass bottle before committing either change.
        let mut inventory = None;
        let ready = if matches!(action, Action::Mud) {
            let bottle = Item::by_name("glass_bottle").unwrap();
            let inv = Arc::make_mut(inventory.insert(self.inventory.clone()));
            if survival {
                inv.eat(Some(bottle))
            } else {
                // Creative keeps the water and receives a bottle if there is space.
                inv.apply_command(Change::Give(bottle, 1)).is_ok()
            }
        } else {
            true
        };
        if !ready
            || (matches!(action, Action::Till) && game.terrain.get([x, y + 1, z]) != AIR)
            || !game.allow_block(self, pos, old, false)
            || !game.allow_block(self, pos, new, true)
            || !game.terrain.change(pos, old, new)
        {
            out.push(game.terrain.update(pos));
            out.push(self.inventory.slot_packet(hand.slot as usize));
            return true;
        }
        self.cancel_mining();
        if let Some(inventory) = inventory {
            self.inventory = inventory;
            self.inventory_dirty = true;
        } else if survival {
            if matches!(action, Action::Wax) {
                Arc::make_mut(&mut self.inventory).consume_held();
                self.inventory_dirty = true;
            } else {
                self.wear_tool(game, false);
            }
        }
        if survival {
            out.push(self.inventory.slot_packet(hand.slot as usize));
        }
        let (event, data) = match action {
            Action::Till | Action::Strip => (Event::Sound("item.use.on"), new),
            Action::Mud => (Event::Sound("bottle.empty"), -1),
            Action::Wax => (Event::Level(2030), 0),
            Action::Unwax => (Event::Level(2031), 0),
            Action::Scrape => (Event::Level(2032), 0),
        };
        game.emit(pos.map(|n| n as f32 + 0.5), event, data);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::{inventory::Inventory, Player},
        config::Settings,
        plugins::Listener,
    };
    use axolotl_sdk::{Action as Response, Event as Hook, Priority};

    fn item(name: &str) -> Item {
        Item::by_name(name).unwrap()
    }
    fn check(from: &str, tool: &str, to: &str) {
        let (new, _) = transform(from, item(tool)).unwrap_or_else(|| panic!("{from} + {tool}"));
        assert_eq!(Item::by_block(new).unwrap().1, to);
    }

    #[test]
    fn strip_till_and_wax_catalog_states() {
        for name in [
            "oak_log",
            "pale_oak_wood",
            "bamboo_block",
            "crimson_stem",
            "warped_hyphae",
        ] {
            let stripped = format!("stripped_{name}");
            check(name, "golden_axe", &stripped);
            assert!(transform(&stripped, item("iron_axe")).is_none());
        }
        for name in ["dirt", "grass_block", "coarse_dirt"] {
            check(name, "copper_shovel", "grass_path");
            check(name, "iron_hoe", "farmland");
        }
        check("grass_path", "wooden_hoe", "farmland");
        check("coarse_dirt", "water_potion", "mud");
        assert!(transform("dirt", item("healing_potion")).is_none());
        for family in [
            "copper",
            "cut_copper",
            "chiseled_copper",
            "copper_grate",
            "copper_bulb",
        ] {
            let mut previous = None;
            for stage in STAGES {
                let waxed = format!("waxed_{stage}{family}");
                let name = if family == "copper" && stage.is_empty() {
                    "copper_block".to_owned()
                } else {
                    format!("{stage}{family}")
                };
                check(&name, "honeycomb", &waxed);
                check(&waxed, "iron_axe", &name);
                assert!(transform(&waxed, item("honeycomb")).is_none());
                if let Some(prev) = previous.as_deref() {
                    check(&name, "iron_axe", prev);
                } else {
                    assert!(transform(&name, item("iron_axe")).is_none());
                }
                previous = Some(name);
            }
        }
    }

    #[test]
    fn costs_follow_success_and_game_mode() -> anyhow::Result<()> {
        let mut game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        game.listeners
            .push(Listener::test(Priority::Normal, false, |ctx| {
                match &ctx.event {
                    Hook::BlockPlace { block, .. } if block.position[0] == 2 => {
                        vec![Response::SetCancelled(true)]
                    }
                    _ => vec![],
                }
            }));
        let player = Arc::new(Player {
            name: "Farmer".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut players = game.players.lock().unwrap();
        let slot = players.get_mut(&player.uuid).unwrap();
        let give = |slot: &mut Slot, name| {
            let mut inv = Inventory::default();
            inv.apply_command(Change::parse("give", name).unwrap())
                .unwrap();
            slot.inventory = Arc::new(inv);
        };
        let click = |slot: &mut Slot, pos| assert!(slot.use_on_block(&game, pos, &mut vec![]));
        give(slot, "iron_hoe");
        let hoe = slot.inventory.hand().stack.item;
        let grass = game.terrain.get([2, 3, 0]);
        click(slot, [2, 3, 0]);
        assert_eq!(game.terrain.get([2, 3, 0]), grass);
        assert!(game.terrain.change([1, 4, 0], AIR, grass));
        click(slot, [1, 3, 0]);
        assert_eq!(game.terrain.get([1, 3, 0]), grass);
        assert_eq!(slot.inventory.hand().stack.item, hoe);
        click(slot, [3, 3, 0]);
        assert_ne!(slot.inventory.hand().stack.item, hoe);
        assert_eq!(game.terrain.get([3, 3, 0]), item("farmland").block as i32);
        give(slot, "water_potion");
        click(slot, [2, 2, 0]);
        assert_eq!(slot.inventory.hand().stack.item, item("water_potion"));
        click(slot, [1, 2, 0]);
        assert_eq!(slot.inventory.hand().stack.item, item("glass_bottle"));
        assert_eq!(game.terrain.get([1, 2, 0]), item("mud").block as i32);
        slot.mode = GameMode::Creative;
        give(slot, "water_potion");
        click(slot, [3, 2, 0]);
        assert_eq!(slot.inventory.hand().stack.item, item("water_potion"));
        assert_eq!(
            Arc::make_mut(&mut slot.inventory)
                .apply_command(Change::Clear(Some(item("glass_bottle")), 0))
                .unwrap()
                .1,
            1
        );
        give(slot, "honeycomb 2");
        for (x, mode) in [(3, GameMode::Survival), (4, GameMode::Creative)] {
            slot.mode = mode;
            let pos = [x, 4, 0];
            assert!(game
                .terrain
                .change(pos, AIR, item("copper_block").block as i32));
            click(slot, pos);
            assert_eq!(game.terrain.get(pos), item("waxed_copper").block as i32);
            assert_eq!(slot.inventory.hand().stack.count, 1);
        }
        Ok(())
    }
}
