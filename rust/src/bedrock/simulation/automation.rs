//! Local redstone updates. Queueing a changed cell and its neighbours also
//! handles falling edges without retaining a registry of all placed wires.
use super::*;
use crate::bedrock::{
    block_use::active::door_sound, fluids::adjacent, inventory::containers::Container,
};

pub(super) fn delay(id: i32) -> Option<u32> {
    let name = states::name(id)?;
    Some(match name {
        "redstone_wire" | "tnt" | "redstone_lamp" | "lit_redstone_lamp" => 1,
        "redstone_torch" | "unlit_redstone_torch" => 2,
        "hopper" => 8,
        "piston" | "sticky_piston" | "powered_comparator" | "unpowered_comparator" => 2,
        "daylight_detector" | "daylight_detector_inverted" => 20,
        "observer" if number(id, "powered_bit") == Some(1) => 2,
        "dropper" | "dispenser" => 4,
        "powered_repeater" | "unpowered_repeater" => {
            2 * (1 + u32::from(number(id, "repeater_delay")?))
        }
        "furnace" | "lit_furnace" | "smoker" | "lit_smoker" | "blast_furnace"
        | "lit_blast_furnace" | "brewing_stand" => 2,
        _ if name.ends_with("_pressure_plate") => 2,
        _ if name.ends_with("door")
            || name.ends_with("fence_gate")
            || name.ends_with("copper_bulb") =>
        {
            1
        }
        _ => return None,
    })
}

fn rear([x, y, z]: Pos, id: i32) -> Pos {
    match states::get(id, "minecraft:cardinal_direction") {
        Some("north") => [x, y, z - 1],
        Some("south") => [x, y, z + 1],
        Some("west") => [x - 1, y, z],
        _ => [x + 1, y, z],
    }
}
fn support(pos: Pos, id: i32) -> Pos {
    let index = match states::get(id, "torch_facing_direction") {
        Some("west") => 2,
        Some("east") => 3,
        Some("north") => 4,
        Some("south") => 5,
        _ => 0,
    };
    adjacent(pos)[index]
}
pub(super) fn source(from: Pos, id: i32, to: Pos) -> Option<u8> {
    Some(match states::name(id)? {
        "redstone_block" => 15,
        "trapped_chest" => 0, // actual power is the number of viewers
        "daylight_detector" | "daylight_detector_inverted" => number(id, "redstone_signal")?,
        "observer" => {
            let watch = states::watched(from, id)?;
            if to != std::array::from_fn(|i| 2 * from[i] - watch[i]) {
                return None;
            }
            15 * number(id, "powered_bit")?
        }
        "unpowered_comparator" | "powered_comparator" => {
            let input = rear(from, id);
            if to != std::array::from_fn(|i| 2 * from[i] - input[i]) {
                return None;
            }
            15 * number(id, "output_lit_bit")?
        }
        "redstone_torch" if support(from, id) != to => 15,
        "lever" => 15 * number(id, "open_bit")?,
        "powered_repeater" | "unpowered_repeater" => {
            let back = rear(from, id);
            if to == [2 * from[0] - back[0], from[1], 2 * from[2] - back[2]] {
                15 * u8::from(states::name(id) == Some("powered_repeater"))
            } else {
                return None;
            }
        }
        n if n.ends_with("_button") => 15 * number(id, "button_pressed_bit")?,
        n if n.ends_with("_pressure_plate") => number(id, "redstone_signal")?,
        _ => return None,
    })
}
// Do not hold Ticks over block lookups. Terrain edits take the locks in
// chunk -> tick order. Only analog output needs the second lookup.
pub(super) fn strength(world: &Terrain, from: Pos, id: i32, to: Pos) -> Option<u8> {
    if states::name(id) == Some("trapped_chest") {
        return Some(
            world
                .ticking
                .lock()
                .unwrap()
                .trapped
                .get(&from)
                .copied()
                .unwrap_or(0),
        );
    }
    let value = source(from, id, to)?;
    if value != 0 && number(id, "output_lit_bit").is_some() {
        return Some(
            world
                .ticking
                .lock()
                .unwrap()
                .analog
                .get(&from)
                .copied()
                .unwrap_or(0),
        );
    }
    Some(value)
}
fn signal(world: &Terrain, at: &dyn Fn(Pos) -> i32, pos: Pos) -> bool {
    adjacent(pos).into_iter().any(|p| {
        let id = at(p);
        strength(world, p, id, pos)
            .or_else(|| number(id, "redstone_signal"))
            .unwrap_or(0)
            > 0
    })
}
// Keyed by properties, independent of the protocol's runtime ID order.
// Updating the four sides via set() would scan 1296 variants up to five times.
const SIDES: [&str; 4] = [
    "redstone_west",
    "redstone_east",
    "redstone_north",
    "redstone_south",
];
fn wire_state(sides: [&str; 4], level: u8) -> i32 {
    fn index(sides: [&str; 4], level: u8) -> usize {
        sides.into_iter().fold(level as usize, |n, side| {
            n * 3
                + match side {
                    "none" => 0,
                    "side" => 1,
                    "up" => 2,
                    _ => unreachable!(),
                }
        })
    }
    static IDS: std::sync::LazyLock<[i32; 1296]> = std::sync::LazyLock::new(|| {
        let mut table = [-1; 1296];
        for &id in states::variants("redstone_wire") {
            let faces = SIDES.map(|key| states::get(id, key).unwrap());
            table[index(faces, number(id, "redstone_signal").unwrap())] = id;
        }
        assert!(!table.contains(&-1));
        table
    });
    IDS[index(sides, level)]
}
fn wire(world: &Terrain, at: &dyn Fn(Pos) -> i32, pos: Pos) -> i32 {
    let mut power = 0;
    let mut sides = ["none"; 4];
    let neighbors = adjacent(pos);
    let open = at(neighbors[1]) == AIR;
    let supported = at(neighbors[0]) != AIR;
    for (i, near) in neighbors.into_iter().enumerate() {
        let other = at(near);
        let input = strength(world, near, other, pos);
        power = power.max(input.unwrap_or(0));
        if i < 2 {
            continue;
        }
        let side = &mut sides[i - 2];
        let [x, y, z] = near;
        let mut dust = other;
        if input.is_some()
            || number(other, "repeater_delay").is_some()
            || number(other, "output_subtract_bit").is_some()
            || states::name(other) == Some("observer")
            || states::name(other) == Some("redstone_wire")
        {
            *side = "side";
        } else if other == AIR && supported {
            dust = at([x, y - 1, z]);
            if states::name(dust) == Some("redstone_wire") {
                *side = "side";
            }
        } else if open && other != AIR && crate::bedrock::fluids::liquid(other).is_none() {
            dust = at([x, y + 1, z]);
            if states::name(dust) == Some("redstone_wire") {
                *side = "up";
            }
        }
        if states::name(dust) == Some("redstone_wire") {
            power = power.max(
                number(dust, "redstone_signal")
                    .unwrap_or(0)
                    .saturating_sub(1),
            );
        }
    }
    // A single connection continues straight. An isolated wire forms a cross.
    let horizontal = sides[..2] != ["none"; 2];
    let vertical = sides[2..] != ["none"; 2];
    for (i, side) in sides.iter_mut().enumerate() {
        if *side == "none" && !(if i < 2 { vertical } else { horizontal }) {
            *side = "side";
        }
    }
    wire_state(sides, power)
}
impl Game {
    pub(super) fn automate(&self, mut pos: Pos, mut id: i32, players: &[&Slot]) {
        let world = &self.terrain;
        let Some(name) = states::name(id) else {
            return;
        };
        let center = pos.map(|n| n as f32 + 0.5);
        match name {
            "piston" | "sticky_piston" => return self.piston(pos, id, players),
            "observer" => {
                let bit = number(id, "powered_bit").unwrap();
                world.change(pos, id, set(id, "powered_bit", 1 - bit).unwrap());
                return;
            }
            "unpowered_comparator" | "powered_comparator" => return self.compare(pos, id),
            "daylight_detector" | "daylight_detector_inverted" => {
                let [x, y, z] = pos;
                let time = world.environment.lock().unwrap().time.rem_euclid(24000) as f32;
                let sky = world.read_blocks(|at| (y + 1..320).all(|h| at([x, h, z]) == AIR));
                let daylight = if sky {
                    ((time - 6000.) * std::f32::consts::TAU / 24000.)
                        .cos()
                        .mul_add(10., 5.)
                        .clamp(0., 15.)
                        .round() as u8
                } else {
                    0
                };
                let output = if name.ends_with("_inverted") {
                    15 - daylight
                } else {
                    daylight
                };
                if !world.change(pos, id, set(id, "redstone_signal", output).unwrap()) {
                    world.ticking.lock().unwrap().wake(pos, id);
                }
                return;
            }
            _ => {}
        }
        if let Some(kind) = Container::machine(id) {
            let powered = matches!(
                kind,
                Container::Hopper | Container::Dispenser | Container::Dropper
            ) && world.read_blocks(|at| signal(world, at, pos));
            self.tick_machine(pos, id, kind, powered);
            if kind == Container::Hopper {
                world.ticking.lock().unwrap().wake(pos, id);
            }
            return;
        }
        if matches!(name, "redstone_torch" | "unlit_redstone_torch") {
            let base = support(pos, id);
            let powered = world.read_blocks(|at| {
                adjacent(base).into_iter().any(|other| {
                    if other == pos {
                        return false;
                    }
                    let state = at(other);
                    strength(world, other, state, base)
                        .or_else(|| number(state, "redstone_signal"))
                        .is_some_and(|level| level > 0)
                })
            });
            let target = if powered {
                "unlit_redstone_torch"
            } else {
                "redstone_torch"
            };
            if target != name {
                if let Some(new) = states::counterpart(id, target) {
                    world.change(pos, id, new);
                }
            }
            return;
        }
        if name.ends_with("_pressure_plate") {
            let count = players
                .iter()
                .filter(|p| p.pose.block() == pos)
                .count()
                .min(150) as u8;
            let level = match name {
                "light_weighted_pressure_plate" => count.min(15),
                "heavy_weighted_pressure_plate" => count.div_ceil(10),
                _ => 15 * u8::from(count > 0),
            };
            if number(id, "redstone_signal") != Some(level)
                && world.change(pos, id, set(id, "redstone_signal", level).unwrap())
            {
                self.emit(
                    center,
                    Kind::Sound(if level > 0 {
                        "button.click_on"
                    } else {
                        "button.click_off"
                    }),
                    -1,
                );
            } else {
                world.ticking.lock().unwrap().wake(pos, id);
            }
            return;
        }
        if name == "redstone_wire" {
            let next = world.read_blocks(|at| wire(world, at, pos));
            if next != id {
                world.change(pos, id, next);
            }
            return;
        }
        if number(id, "repeater_delay").is_some() {
            let input = rear(pos, id);
            let other = world.get(input);
            let on = strength(world, input, other, pos)
                .or_else(|| number(other, "redstone_signal"))
                .unwrap_or(0)
                > 0;
            let target = if on {
                "powered_repeater"
            } else {
                "unpowered_repeater"
            };
            if name != target {
                world.change(pos, id, states::counterpart(id, target).unwrap());
            }
            return;
        }
        if number(id, "upper_block_bit") == Some(1) {
            let Some((lower, expected)) = states::door_partner(pos, id) else {
                return;
            };
            if world.get(lower) != expected {
                return;
            }
            pos = lower;
            id = expected;
        }
        let partner = states::door_partner(pos, id);
        let on = world.read_blocks(|at| {
            signal(world, at, pos) || partner.is_some_and(|(top, _)| signal(world, at, top))
        });
        match name {
            "tnt" => {
                if on {
                    self.prime_automatic(pos, id);
                }
            }
            "redstone_lamp" | "lit_redstone_lamp" => {
                let target = if on {
                    "lit_redstone_lamp"
                } else {
                    "redstone_lamp"
                };
                if name != target {
                    world.change(pos, id, states::first(target).unwrap());
                }
            }
            n if n.ends_with("copper_bulb") => {
                if number(id, "powered_bit") != Some(on.into()) {
                    let mut next = set(id, "powered_bit", u8::from(on)).unwrap();
                    if on {
                        next = set(next, "lit", 1 - number(id, "lit").unwrap()).unwrap();
                    }
                    world.change(pos, id, next);
                }
            }
            _ => {
                let changed = {
                    let mut ticks = world.ticking.lock().unwrap();
                    if on {
                        ticks.powered.insert(pos)
                    } else {
                        ticks.powered.remove(&pos)
                    }
                };
                if !changed || number(id, "open_bit") == Some(on.into()) {
                    return;
                }
                let Some(new) = set(id, "open_bit", u8::from(on)) else {
                    return;
                };
                let mut edits = vec![(pos, id, new)];
                if let Some((top, other)) = partner {
                    edits.push((top, other, set(other, "open_bit", u8::from(on)).unwrap()));
                }
                if world.change_all(&edits) {
                    let sound = if name.ends_with("door") {
                        Kind::Play(door_sound(name, on))
                    } else if on {
                        Kind::Sound("fence_gate.open")
                    } else {
                        Kind::Sound("fence_gate.close")
                    };
                    self.emit(center, sound, -1);
                }
            }
        }
    }
}

impl Game {
    // The wire-facing block state carries only the lit bit. Recompute the
    // analog level on load and notify adjacent cells even for e.g. 6 -> 7.
    fn compare(&self, pos: Pos, id: i32) {
        let world = &self.terrain;
        let input = rear(pos, id);
        let other = world.get(input);
        let main = if let Some(kind) = Container::at(other) {
            world.signal_from_inventory(input, kind)
        } else {
            strength(world, input, other, pos)
                .or_else(|| number(other, "redstone_signal"))
                .or_else(|| number(other, "composter_fill_level"))
                .or_else(|| number(other, "fill_level").map(|n| n.div_ceil(2)))
                .or_else(|| number(other, "bite_counter").map(|n| 14u8.saturating_sub(2 * n)))
                .unwrap_or(0)
        };
        let sides = adjacent(pos);
        let range = if input[0] == pos[0] { 2..4 } else { 4..6 };
        let side = sides[range]
            .iter()
            .map(|&p| {
                let other = world.get(p);
                strength(world, p, other, pos)
                    .or_else(|| number(other, "redstone_signal"))
                    .unwrap_or(0)
            })
            .max()
            .unwrap_or(0);
        let level = if number(id, "output_subtract_bit") == Some(1) {
            main.saturating_sub(side)
        } else if main >= side {
            main
        } else {
            0
        };
        let target = if level == 0 {
            "unpowered_comparator"
        } else {
            "powered_comparator"
        };
        let new = states::counterpart(id, target)
            .and_then(|v| set(v, "output_lit_bit", u8::from(level > 0)))
            .unwrap_or(id);
        if new != id && !world.change(pos, id, new) {
            return;
        }
        let changed = {
            let mut ticks = world.ticking.lock().unwrap();
            let old = if level == 0 {
                ticks.analog.remove(&pos)
            } else {
                ticks.analog.insert(pos, level)
            };
            old.unwrap_or(0) != level
        };
        if changed {
            let output = std::array::from_fn(|k| 2 * pos[k] - input[k]);
            let state = world.get(output);
            world.ticking.lock().unwrap().wake(output, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn game() -> Game {
        Game::new(&crate::config::Settings::parse("gamemode=survival").unwrap()).unwrap()
    }
    fn tick(g: &Game, n: usize) {
        for _ in 0..n {
            g.tick_blocks(std::iter::empty());
        }
    }
    #[test]
    fn dust_attenuates_and_drains_on_source_removal() {
        let g = game();
        let w = &g.terrain;
        let source = states::first("redstone_block").unwrap();
        w.change([0, 4, 0], AIR, source);
        for x in 1..=16 {
            w.change([x, 4, 0], AIR, states::first("redstone_wire").unwrap());
        }
        w.change([4, 4, 1], AIR, states::first("redstone_lamp").unwrap());
        tick(&g, 20);
        assert_eq!(states::name(w.get([4, 4, 1])), Some("lit_redstone_lamp"));
        for x in 1..=16 {
            let id = w.get([x, 4, 0]);
            assert_eq!(number(id, "redstone_signal"), Some(16 - x as u8));
            assert_eq!(Item::by_block(id).unwrap().0.identifier(), Some("redstone"));
        }
        w.change([0, 4, 0], source, AIR);
        tick(&g, 30);
        assert_eq!(states::name(w.get([4, 4, 1])), Some("redstone_lamp"));
        assert_eq!(number(w.get([2, 4, 0]), "redstone_signal"), Some(0));
        assert!(w.ticking.lock().unwrap().queue.is_empty());
    }
    #[test]
    fn dust_steps_both_ways_until_covered() {
        let g = game();
        let w = &g.terrain;
        let source = states::first("redstone_block").unwrap();
        let low = [1, 4, 0];
        let high = [2, 5, 0];
        let cover = [1, 5, 0];
        let stone = Item::by_name("stone").unwrap().block as i32;
        let dust = states::first("redstone_wire").unwrap();
        w.change([2, 4, 0], AIR, stone);
        w.change(low, AIR, dust);
        w.change(high, AIR, dust);
        for (power, receiver) in [([0, 4, 0], high), ([3, 5, 0], low)] {
            w.change(power, AIR, source);
            tick(&g, 5);
            assert_eq!(states::get(w.get(low), "redstone_east"), Some("up"));
            assert_eq!(number(w.get(receiver), "redstone_signal"), Some(14));
            w.change(cover, AIR, stone);
            tick(&g, 4);
            assert_eq!(number(w.get(receiver), "redstone_signal"), Some(0));
            w.change(cover, stone, AIR);
            tick(&g, 4);
            assert_eq!(number(w.get(receiver), "redstone_signal"), Some(14));
            w.change(power, source, AIR);
            tick(&g, 24);
            assert_eq!(number(w.get(receiver), "redstone_signal"), Some(0));
        }
    }
    #[test]
    fn repeater_drives_both_door_halves_and_bulb_latches() {
        let g = game();
        let w = &g.terrain;
        let source = states::first("redstone_block").unwrap();
        let door = states::first("iron_door").unwrap();
        let pos = [0, 4, 2];
        let (top, upper) = states::door_partner(pos, door).unwrap();
        let r = states::orient(states::first("unpowered_repeater").unwrap(), 1, 1., 0.);
        w.change_all(&[
            (pos, AIR, door),
            (top, AIR, upper),
            ([0, 4, 1], AIR, r),
            ([0, 4, 0], AIR, source),
            ([1, 4, 0], AIR, states::first("copper_bulb").unwrap()),
        ]);
        tick(&g, 3);
        assert_eq!(number(w.get(pos), "open_bit"), Some(1));
        assert_eq!(number(w.get(top), "open_bit"), Some(1));
        w.change([0, 4, 0], source, AIR);
        tick(&g, 4);
        assert_eq!(w.get(pos), door);
        assert_eq!(w.get(top), upper);
        assert_eq!(number(w.get([1, 4, 0]), "lit"), Some(1));
    }
    #[test]
    fn torch_inverts_power_to_its_support() {
        let g = game();
        let w = &g.terrain;
        let base = [0, 4, 0];
        let pos = [1, 4, 0];
        let torch = states::orient(states::first("redstone_torch").unwrap(), 5, 0., 0.);
        assert_eq!(support(pos, torch), base);
        w.change(base, AIR, Item::by_name("stone").unwrap().block as i32);
        w.change(pos, AIR, torch);
        tick(&g, 3);
        let source = states::first("redstone_block").unwrap();
        w.change([-1, 4, 0], AIR, source);
        tick(&g, 2);
        assert_eq!(states::name(w.get(pos)), Some("unlit_redstone_torch"));
        w.change([-1, 4, 0], source, AIR);
        tick(&g, 2);
        assert_eq!(w.get(pos), torch);
    }
    #[test]
    fn gravity_wakes_after_support_removal_and_powder_hardens() {
        let g = game();
        let w = &g.terrain;
        let sand = states::first("sand").unwrap();
        let stone = Item::by_name("stone").unwrap().block as i32;
        w.change([0, 7, 0], AIR, stone);
        w.change([0, 8, 0], AIR, sand);
        tick(&g, 4);
        assert_eq!(w.get([0, 8, 0]), sand);
        w.change([0, 7, 0], stone, AIR);
        tick(&g, 10);
        assert_eq!(w.get([0, 4, 0]), sand);
        w.change([1, 4, 0], AIR, states::first("water").unwrap());
        w.change(
            [1, 6, 0],
            AIR,
            states::first("red_concrete_powder").unwrap(),
        );
        tick(&g, 4);
        assert_eq!(label(w.get([1, 5, 0])), Some("red_concrete"));
    }
}
