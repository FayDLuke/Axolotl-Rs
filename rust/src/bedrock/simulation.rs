//! Local block updates. Adapted from PNX BlockCrops, BlockFarmland,
//! BlockSweetBerryBush, BlockNetherWart, BlockButton and Oxidizable.
use super::{
    block_use::{copper, STAGES},
    inventory::Item,
    states::{self, number, set},
    world::{AIR, DIRT},
    world_event::Kind,
    Game, Pos, Slot, Terrain,
};
use std::collections::{BTreeMap, HashMap, HashSet};
mod automation;
mod physics;
mod pistons;

#[derive(Default)]
pub(super) struct Ticks {
    clock: u64,
    powered: HashSet<Pos>,
    analog: HashMap<Pos, u8>,
    trapped: HashMap<Pos, u8>,
    deadlines: HashMap<Pos, u64>,
    queue: BTreeMap<(u64, Pos), i32>,
}
fn roll(n: u32) -> u32 {
    getrandom::u32().unwrap_or(0) % n
}
fn label(id: i32) -> Option<&'static str> {
    if id == AIR {
        return None;
    }
    states::name(id).or_else(|| Item::by_block(id).map(|v| v.1))
}
fn crop(id: i32) -> Option<(&'static str, u8)> {
    match states::name(id)? {
        "wheat" | "carrots" | "potatoes" | "beetroot" | "pumpkin_stem" | "melon_stem" => {
            Some(("growth", 7))
        }
        "sweet_berry_bush" => Some(("growth", 3)),
        "torchflower_crop" => Some(("growth", 2)),
        "nether_wart" => Some(("age", 3)),
        "cocoa" => Some(("age", 2)),
        _ => None,
    }
}
pub(super) fn grow(id: i32, amount: u8) -> Option<i32> {
    let (key, max) = crop(id)?;
    let n = number(id, key)?;
    if n >= max {
        return None;
    }
    let next = (n + amount).min(max);
    if next == max && states::name(id) == Some("torchflower_crop") {
        let flower = Item::by_name("torchflower")?.block;
        return (flower != 0).then_some(flower as i32);
    }
    set(id, key, next)
}
impl Terrain {
    // Viewer counts are session-local. Reevaluate adjacent circuits only
    // when a chest's actual output changes, including its last viewer leaving.
    pub(super) fn trapped_power(&self, counts: HashMap<Pos, u8>) {
        let old = {
            let mut ticks = self.ticking.lock().unwrap();
            if ticks.trapped == counts {
                return;
            }
            std::mem::replace(&mut ticks.trapped, counts.clone())
        };
        let changed = old
            .keys()
            .chain(counts.keys())
            .copied()
            .collect::<HashSet<_>>();
        for pos in changed {
            if old.get(&pos) == counts.get(&pos) {
                continue;
            }
            for p in super::fluids::adjacent(pos) {
                let id = self.get(p);
                self.ticking.lock().unwrap().wake(p, id);
            }
        }
    }
}
impl Ticks {
    #[cfg(test)]
    pub(in crate::bedrock) fn scheduled(&self, pos: Pos) -> bool {
        self.deadlines.contains_key(&pos)
    }
    pub(super) fn wake_liquid(&mut self, pos: Pos, id: i32) {
        if !self.deadlines.contains_key(&pos) {
            if let Some(fluid) = super::fluids::liquid(id) {
                let deadline = self.clock + u64::from(fluid.delay());
                self.queue.insert((deadline, pos), id);
                self.deadlines.insert(pos, deadline);
            }
        }
    }
    pub(super) fn neighbor(&mut self, pos: Pos, id: i32, changed: Pos) {
        self.wake(pos, id);
        if states::name(id) == Some("observer")
            && states::watched(pos, id) == Some(changed)
            && number(id, "powered_bit") == Some(0)
            && !self.deadlines.contains_key(&pos)
        {
            let deadline = self.clock + 2;
            self.deadlines.insert(pos, deadline);
            self.queue.insert((deadline, pos), id);
        }
    }
    pub(super) fn feeds_support(&self, from: Pos, to: Pos, old: i32, new: i32) -> bool {
        [old, new].iter().any(|&id| {
            states::name(id) == Some("redstone_wire") || automation::source(from, id, to).is_some()
        })
    }
    pub(super) fn wake(&mut self, pos: Pos, id: i32) {
        if let Some(&t) = self.deadlines.get(&pos) {
            // A neighbour can wake a copper component before its next
            // random oxidation tick. Never postpone a pending signal.
            if t <= self.clock + 1 || automation::delay(id) != Some(1) {
                return;
            }
            self.queue.remove(&(t, pos));
        }
        self.wake_liquid(pos, id);
        if let Some(delay) = automation::delay(id).or_else(|| physics::falling(id).then_some(2)) {
            let deadline = self.clock + u64::from(delay);
            self.queue.insert((deadline, pos), id);
            self.deadlines.insert(pos, deadline);
        }
    }
    pub(super) fn track(&mut self, pos: Pos, id: i32) {
        if let Some(deadline) = self.deadlines.remove(&pos) {
            self.queue.remove(&(deadline, pos));
        }
        if number(id, "output_subtract_bit").is_none() {
            self.analog.remove(&pos);
        }
        if number(id, "open_bit").is_none() {
            self.powered.remove(&pos);
        }
        self.wake(pos, id);
        if self.deadlines.contains_key(&pos) {
            return;
        }
        let Some(name) = label(id) else {
            return;
        };
        let delay = if number(id, "button_pressed_bit") == Some(1) {
            if matches!(name, "stone_button" | "polished_blackstone_button") {
                20
            } else {
                30
            }
        } else if name == "fire" {
            30 + roll(10)
        } else if matches!(name, "cactus" | "reeds") {
            200 + roll(200)
        } else if name == "farmland" {
            40 + roll(80)
        } else if crop(id).is_some()
            || copper(name).is_some_and(|(wax, stage, _)| !wax && stage < 3)
        {
            300 + roll(1800)
        } else {
            return;
        };
        let deadline = self.clock + u64::from(delay);
        self.queue.insert((deadline, pos), id);
        self.deadlines.insert(pos, deadline);
    }
    fn due(&mut self) -> Vec<(Pos, i32)> {
        self.clock += 1;
        let mut result = vec![];
        // Keep the lock order independent of Terrain::change_all. Recheck each
        // state when committing because a player may already have replaced it.
        while result.len() < 64
            && self
                .queue
                .first_key_value()
                .is_some_and(|((t, _), _)| *t <= self.clock)
        {
            let ((_, pos), id) = self.queue.pop_first().unwrap();
            self.deadlines.remove(&pos);
            result.push((pos, id));
            if super::fluids::liquid(id).is_none()
                && !physics::falling(id)
                && automation::delay(id).is_none()
            {
                self.track(pos, id);
            }
        }
        result
    }
}

fn oxidize(world: &Terrain, [x, y, z]: Pos, old: i32) -> Option<i32> {
    let (false, stage, family) = copper(label(old)?)? else {
        return None;
    };
    if stage == 3 || roll(1125) >= 64 {
        return None;
    }
    let (mut same, mut older) = (0, 0);
    for dx in -4i32..=4 {
        for dy in -4i32..=4 {
            for dz in -4i32..=4 {
                if !(1..=4).contains(&(dx.abs() + dy.abs() + dz.abs())) {
                    continue;
                }
                let id = world.get([x + dx, y + dy, z + dz]);
                let Some((_, n, _)) = label(id).and_then(copper) else {
                    continue;
                };
                if n < stage {
                    return None;
                }
                if n > stage {
                    older += 1;
                } else {
                    same += 1;
                }
            }
        }
    }
    let ratio = (older + 1) as f32 / (older + same + 1) as f32;
    let chance = ratio * ratio * if stage == 0 { 0.75 } else { 1. };
    if roll(10000) as f32 >= chance * 10000. {
        return None;
    }
    let name = format!("{}{family}", STAGES[stage + 1]);
    states::counterpart(old, &name).or_else(|| {
        Item::by_name(&name)
            .filter(|v| v.block != 0)
            .map(|v| v.block as i32)
    })
}

fn hydrate(world: &Terrain, [x, y, z]: Pos, id: i32) -> Option<i32> {
    let moisture = number(id, "moisturized_amount")?;
    let wet = world.read_blocks(|at| {
        (-4..=4).any(|dx| {
            (-4..=4).any(|dz| {
                (y..=y + 1).any(|h| states::name(at([x + dx, h, z + dz])) == Some("water"))
            })
        })
    });
    if wet {
        return set(id, "moisturized_amount", 7);
    }
    if moisture > 0 {
        return set(id, "moisturized_amount", moisture - 1);
    }
    crop(world.get([x, y + 1, z])).is_none().then_some(DIRT)
}

impl Game {
    pub(super) fn tick_blocks<'a>(&self, players: impl Iterator<Item = &'a Slot>) {
        let due = self.terrain.ticking.lock().unwrap().due();
        if due.is_empty() {
            return;
        }
        let active: Vec<_> = players
            .filter(|p| p.active && !p.dead && p.mode != super::GameMode::Spectator)
            .collect();
        let centers: Vec<_> = active.iter().map(|p| p.pose.block()).collect();
        for (pos, id) in due {
            if self.terrain.get(pos) != id {
                continue;
            }
            if automation::delay(id).is_some() || states::name(id) == Some("observer") {
                self.automate(pos, id, &active);
                if states::name(id)
                    .and_then(copper)
                    .is_some_and(|(wax, stage, _)| !wax && stage < 3)
                    && self.terrain.get(pos) == id
                {
                    if centers
                        .iter()
                        .any(|p| p[0].abs_diff(pos[0]) <= 64 && p[2].abs_diff(pos[2]) <= 64)
                    {
                        if let Some(new) = oxidize(&self.terrain, pos, id) {
                            self.terrain.change(pos, id, new);
                            continue;
                        }
                    }
                    let mut ticks = self.terrain.ticking.lock().unwrap();
                    if !ticks.deadlines.contains_key(&pos) {
                        let deadline = ticks.clock + 300 + u64::from(roll(1800));
                        ticks.deadlines.insert(pos, deadline);
                        ticks.queue.insert((deadline, pos), id);
                    }
                }
                continue;
            }
            if physics::falling(id) || states::name(id) == Some("fire") {
                self.physics(pos, id);
                continue;
            }
            if let Some(fluid) = super::fluids::liquid(id) {
                fluid.tick(self, pos, id);
                continue;
            }
            if number(id, "button_pressed_bit") == Some(1) {
                if self
                    .terrain
                    .change(pos, id, set(id, "button_pressed_bit", 0).unwrap())
                {
                    self.emit(
                        pos.map(|n| n as f32 + 0.5),
                        Kind::Sound("button.click_off"),
                        -1,
                    );
                }
                continue;
            }
            if !centers
                .iter()
                .any(|p| p[0].abs_diff(pos[0]) <= 64 && p[2].abs_diff(pos[2]) <= 64)
            {
                continue;
            }
            let Some(name) = label(id) else {
                continue;
            };
            let [x, y, z] = pos;
            if matches!(name, "cactus" | "reeds") {
                self.grow_column(pos, id);
                continue;
            }
            let next = if name == "farmland" {
                hydrate(&self.terrain, pos, id)
            } else if crop(id).is_some() {
                let below = self.terrain.get([x, y - 1, z]);
                let chance = match name {
                    "nether_wart" => 10,
                    "sweet_berry_bush" | "cocoa" => 5,
                    _ if number(below, "moisturized_amount") == Some(7) => 2,
                    _ => 4,
                };
                if roll(chance) != 0 {
                    continue;
                }
                if matches!(name, "pumpkin_stem" | "melon_stem") && number(id, "growth") == Some(7)
                {
                    let fruit = if name == "pumpkin_stem" {
                        "pumpkin"
                    } else {
                        "melon_block"
                    };
                    let near = [[x - 1, y, z], [x + 1, y, z], [x, y, z - 1], [x, y, z + 1]];
                    if near
                        .iter()
                        .any(|p| label(self.terrain.get(*p)) == Some(fruit))
                    {
                        continue;
                    }
                    let at = near[roll(4) as usize];
                    let floor = self.terrain.get([at[0], y - 1, at[2]]);
                    if matches!(label(floor), Some("farmland" | "dirt" | "grass_block"))
                        && !self.animals.occupies(at, id)
                        && !centers.contains(&at)
                    {
                        if let Some(block) = Item::by_name(fruit).filter(|v| v.block != 0) {
                            self.terrain.change(at, AIR, block.block as i32);
                        }
                    }
                    continue;
                }
                grow(id, 1)
            } else {
                oxidize(&self.terrain, pos, id)
            };
            if let Some(new) = next {
                self.terrain.change(pos, id, new);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn growth_hydration_and_scheduled_release() {
        let world = Terrain::default();
        let pos = [0, 3, 0];
        let dry = states::first("farmland").unwrap();
        assert_eq!(hydrate(&world, pos, dry), Some(DIRT));
        assert!(world.change([4, 4, 0], AIR, states::first("water").unwrap()));
        let wet = hydrate(&world, pos, dry).unwrap();
        assert_eq!(number(wet, "moisturized_amount"), Some(7));
        for (name, key, max) in [
            ("wheat", "growth", 7),
            ("nether_wart", "age", 3),
            ("sweet_berry_bush", "growth", 3),
            ("cocoa", "age", 2),
        ] {
            let mut id = states::first(name).unwrap();
            for n in 1..=max {
                id = grow(id, 1).unwrap();
                assert_eq!(number(id, key), Some(n));
            }
            assert!(grow(id, 1).is_none());
        }
        let mut ticks = Ticks::default();
        let button = set(
            states::first("stone_button").unwrap(),
            "button_pressed_bit",
            1,
        )
        .unwrap();
        ticks.track(pos, button);
        for _ in 0..19 {
            assert!(ticks.due().is_empty());
        }
        assert_eq!(ticks.due(), vec![(pos, button)]);
        ticks.track(pos, AIR);
        assert!(ticks.queue.is_empty());
    }
}
