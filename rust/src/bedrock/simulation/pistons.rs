//! Static piston endpoints. Plan the complete line before changing any cells.
//! Block entities, paired blocks and occupied destinations cannot be moved.
use super::*;
use crate::bedrock::{
    fluids::{adjacent, liquid},
    inventory::containers::Container,
    world::BEDROCK,
};

fn movable(id: i32) -> bool {
    if id == AIR || id == BEDROCK || liquid(id).is_some() || Container::at(id).is_some() {
        return false;
    }
    let Some(name) = label(id) else {
        return false;
    };
    !matches!(
        name,
        "obsidian"
            | "crying_obsidian"
            | "reinforced_deepslate"
            | "end_portal_frame"
            | "barrier"
            | "structure_block"
            | "jigsaw"
            | "respawn_anchor"
            | "spawner"
            | "mob_spawner"
            | "piston"
            | "sticky_piston"
            | "piston_arm_collision"
            | "sticky_piston_arm_collision"
            | "redstone_wire"
            | "powered_repeater"
            | "unpowered_repeater"
            | "powered_comparator"
            | "unpowered_comparator"
            | "fire"
            | "lever"
            | "reeds"
            | "cactus"
            | "ladder"
            | "slime"
            | "honey_block"
    ) && !name.ends_with("_door")
        && !name.ends_with("torch")
        && !name.ends_with("_button")
        && !name.ends_with("pressure_plate")
        && !name.ends_with("_bed")
        && !name.ends_with("command_block")
        && crop(id).is_none()
}

impl Game {
    pub(super) fn piston(&self, pos: Pos, id: i32, players: &[&Slot]) {
        if !self.listeners.is_empty() {
            return;
        }
        let Some((front, head)) = states::piston_pair(pos, id) else {
            return;
        };
        let world = &self.terrain;
        let powered = adjacent(pos).into_iter().filter(|&p| p != front).any(|p| {
            let input = world.get(p);
            automation::strength(world, p, input, pos)
                .or_else(|| number(input, "redstone_signal"))
                .unwrap_or(0)
                > 0
        });
        let extended = world.get(front) == head;
        if powered == extended {
            return;
        }
        let step = |at: Pos| std::array::from_fn(|k| at[k] + front[k] - pos[k]);
        let blocked = |at, block| {
            players
                .iter()
                .any(|p| p.pose.intersects(at, p.movement.height()))
                || self.animals.occupies(at, block)
        };
        let mut edits = Vec::new();
        if powered {
            let mut at = front;
            let mut moving = head;
            for distance in 0..=12 {
                if !(-64..320).contains(&at[1]) || blocked(at, moving) {
                    return;
                }
                let old = world.get(at);
                if old != moving {
                    edits.push((at, old, moving));
                }
                if old == AIR {
                    break;
                }
                if distance == 12 || !movable(old) || world.dependent(at, old).is_some() {
                    return;
                }
                moving = old;
                at = step(at);
            }
        } else {
            let beyond = step(front);
            let old = world.get(beyond);
            if states::name(id) == Some("sticky_piston")
                && movable(old)
                && world.dependent(beyond, old).is_none()
                && !blocked(front, old)
            {
                edits.push((beyond, old, AIR));
                edits.push((front, head, old));
            } else {
                edits.push((front, head, AIR));
            }
        }
        if world.change_all(&edits) {
            self.emit(
                pos.map(|v| v as f32 + 0.5),
                Kind::Play(if powered {
                    "tile.piston.out"
                } else {
                    "tile.piston.in"
                }),
                -1,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn game() -> Game {
        Game::new(&crate::config::Settings::parse("").unwrap()).unwrap()
    }
    fn tick(g: &Game, n: usize) {
        for _ in 0..n {
            g.tick_blocks(std::iter::empty());
        }
    }
    fn face(name: &str) -> i32 {
        set(states::first(name).unwrap(), "facing_direction", 4).unwrap()
    }
    #[test]
    fn twelve_blocks_move_once_but_thirteen_are_rejected() {
        for n in [12, 13] {
            let g = game();
            let w = &g.terrain;
            let id = face("piston");
            let stone = Item::by_name("stone").unwrap().block as i32;
            w.change([0, 4, 0], AIR, id);
            for i in 1..=n {
                w.change([i, 4, 0], AIR, stone);
            }
            w.change([-1, 4, 0], AIR, states::first("redstone_block").unwrap());
            tick(&g, 6);
            if n == 12 {
                assert_eq!(w.get([1, 4, 0]), face("piston_arm_collision"));
                assert_eq!(w.get([13, 4, 0]), stone);
                assert!(w.remove_block([1, 4, 0], face("piston_arm_collision")));
                assert_eq!(w.get([0, 4, 0]), AIR);
            } else {
                assert_eq!(w.get([1, 4, 0]), stone);
                assert_eq!(w.get([14, 4, 0]), AIR);
            }
        }
    }
    #[test]
    fn sticky_pulls_only_a_movable_block() {
        for n in ["stone", "obsidian", "chest"] {
            let g = game();
            let w = &g.terrain;
            let id = face("sticky_piston");
            let block = Item::by_name(n).unwrap().block as i32;
            let power = states::first("redstone_block").unwrap();
            w.change([0, 4, 0], AIR, id);
            w.change([1, 4, 0], AIR, block);
            w.change([-1, 4, 0], AIR, power);
            tick(&g, 2);
            if n == "stone" {
                assert_eq!(w.get([1, 4, 0]), face("sticky_piston_arm_collision"));
                assert_eq!(w.get([2, 4, 0]), block);
            } else {
                assert_eq!(w.get([1, 4, 0]), block);
            }
            w.change([-1, 4, 0], power, AIR);
            tick(&g, 3);
            assert_eq!(w.get([1, 4, 0]), block);
            assert_eq!(w.get([2, 4, 0]), AIR);
        }
    }
    #[test]
    fn observer_ignores_side_changes_and_pulses_for_two_ticks() {
        let g = game();
        let w = &g.terrain;
        let pos = [0, 4, 0];
        let observer = set(
            states::first("observer").unwrap(),
            "minecraft:facing_direction",
            "east",
        )
        .unwrap();
        let lamp = states::first("redstone_lamp").unwrap();
        w.change(pos, AIR, observer);
        w.change([-1, 4, 0], AIR, lamp);
        w.change([0, 4, 1], AIR, BEDROCK);
        tick(&g, 6);
        assert_eq!(w.get(pos), observer);
        assert_eq!(w.get([-1, 4, 0]), lamp);
        w.change([1, 4, 0], AIR, BEDROCK);
        tick(&g, 1);
        assert_eq!(w.get(pos), observer);
        tick(&g, 2);
        assert_eq!(number(w.get(pos), "powered_bit"), Some(1));
        assert_eq!(states::name(w.get([-1, 4, 0])), Some("lit_redstone_lamp"));
        tick(&g, 2);
        assert_eq!(w.get(pos), observer);
        assert_eq!(w.get([-1, 4, 0]), lamp);
    }
    #[test]
    fn day_and_night_switch_opposite_outputs() {
        let g = game();
        for (x, n) in ["daylight_detector", "daylight_detector_inverted"]
            .iter()
            .enumerate()
        {
            g.terrain
                .change([x as i32, 4, 0], AIR, states::first(n).unwrap());
        }
        for (time, expected) in [(6000, 15), (18000, 0)] {
            g.terrain.environment.lock().unwrap().time = time;
            tick(&g, 20);
            assert_eq!(
                number(g.terrain.get([0, 4, 0]), "redstone_signal"),
                Some(expected)
            );
            assert_eq!(
                number(g.terrain.get([1, 4, 0]), "redstone_signal"),
                Some(15 - expected)
            );
        }
    }
}
