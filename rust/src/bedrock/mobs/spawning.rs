//! Bedrock spawn groups for the supported Overworld species.
use super::{roll, Animal, BTreeMap, Game, GameMode, HashMap, Item, Ordering, Pos, Slot, Species};
use crate::bedrock::{
    states,
    world::{AIR, GRASS_BLOCK},
    Terrain,
};
use std::sync::LazyLock;
use uuid::Uuid;

static BLOCKS: LazyLock<HashMap<i32, &'static str>> = LazyLock::new(|| {
    Item::block_names()
        .map(|(id, name)| (id, name.trim_start_matches("minecraft:")))
        .collect()
});

pub(super) fn block(id: i32) -> Option<&'static str> {
    states::name(id).or_else(|| BLOCKS.get(&id).copied())
}

pub(super) fn edible(id: i32) -> bool {
    matches!(
        block(id),
        Some("short_grass" | "tallgrass" | "short_dry_grass" | "tall_dry_grass")
    )
}

// Find block light above seven. A level-15 source cannot exceed that
// threshold farther than seven steps through transparent cells.
pub(super) fn lit(terrain: &Terrain, pos: Pos) -> bool {
    terrain.read_blocks(|at| {
        // The whole flood is inside a 15³ cube. Avoid a hash allocation
        // per light check when several spiders share a dark area.
        let mut visited = [[0u16; 15]; 15];
        visited[7][7] = 1 << 7;
        let mut queue = std::collections::VecDeque::from([(pos, 0)]);
        while let Some(([x, y, z], d)) = queue.pop_front() {
            let id = at([x, y, z]);
            if id != AIR {
                let light = match block(id) {
                    Some("torch" | "end_rod") => 14,
                    Some(
                        "glowstone" | "sea_lantern" | "lantern" | "shroomlight" | "jack_o_lantern"
                        | "lava" | "flowing_lava" | "fire" | "lit_redstone_lamp",
                    ) => 15,
                    Some("soul_torch" | "soul_lantern" | "soul_fire") => 10,
                    _ => 0,
                };
                if light > d + 7 {
                    return true;
                }
                if !super::collision::passable(id) {
                    continue;
                }
            }
            if d >= 7 {
                continue;
            }
            for p in [
                [x - 1, y, z],
                [x + 1, y, z],
                [x, y - 1, z],
                [x, y + 1, z],
                [x, y, z - 1],
                [x, y, z + 1],
            ] {
                let row = &mut visited[(p[0] - pos[0] + 7) as usize][(p[1] - pos[1] + 7) as usize];
                let bit = 1u16 << (p[2] - pos[2] + 7);
                if *row & bit == 0 {
                    *row |= bit;
                    queue.push_back((p, d + 1));
                }
            }
        }
        false
    })
}

fn group(night: bool, biome: i32, water: bool) -> (Species, usize) {
    use Species::*;
    if !night {
        return match roll(40) {
            0..8 => (Cow, 2 + roll(2) as usize),
            8..18 => (Chicken, 2 + roll(3) as usize),
            18..30 => (Sheep, 2 + roll(2) as usize),
            _ => (Pig, 1 + roll(3) as usize),
        };
    }
    if water {
        return (Drowned, 2 + roll(3) as usize);
    }
    let desert = matches!(biome, 2 | 17 | 130);
    let frozen = matches!(biome,11..=13|26|30|31|140|158|182..=185);
    let extra = if desert {
        240
    } else if frozen {
        120
    } else if biome == 194 {
        20
    } else {
        0
    };
    match roll(205 + extra) {
        0..55 => (Zombie, 2),
        55..105 => (Spider, 1),
        105..155 => (Skeleton, 2),
        155..205 => (Creeper, 2),
        _ if desert => (Husk, 2 + roll(3) as usize),
        _ if frozen => (
            if roll(5) == 0 { Skeleton } else { Stray },
            1 + roll(2) as usize,
        ),
        _ => (CaveSpider, 1),
    }
}

impl Animal {
    pub(super) fn despawn(&mut self, players: &HashMap<Uuid, Slot>) -> bool {
        if !self.traits.natural || !self.species.hostile() || self.dying > 0 || self.traits.ignited
        {
            return false;
        }
        let [x, y, z] = self.position;
        let nearest = players
            .values()
            .filter(|p| p.active && p.mode != GameMode::Spectator)
            .map(|p| {
                let [a, b, c] = p.pose.feet();
                (x - a).hypot(y - b).hypot(z - c)
            })
            .fold(f32::INFINITY, f32::min);
        if !nearest.is_finite() {
            return false;
        }
        if nearest <= 32. {
            self.motion.idle = 0;
        } else {
            self.motion.idle = self.motion.idle.saturating_add(1);
        }
        nearest > 128. || (self.motion.idle >= 600 && roll(800) == 0)
    }
}

impl Game {
    pub(super) fn spawn_herd(
        &self,
        animals: &mut BTreeMap<u32, Animal>,
        players: &HashMap<Uuid, Slot>,
    ) {
        if (!self.settings.spawn_animals && !self.settings.spawn_monsters)
            || animals.len() >= 40
            || players.is_empty()
            || self.animals.spawn_ticks.fetch_add(1, Ordering::Relaxed) % 400 != 399
        {
            return;
        }
        let env = *self.terrain.environment.lock().unwrap();
        let night = (12000..23000).contains(&env.time.rem_euclid(24000));
        if (night && (!self.settings.spawn_monsters || env.difficulty == 0))
            || (!night && !self.settings.spawn_animals)
        {
            return;
        }
        let eligible = players
            .values()
            .filter(|p| p.active && !p.dead && p.mode != GameMode::Spectator);
        let count = eligible.clone().count();
        if count == 0 {
            return;
        }
        let player = eligible.clone().nth(roll(count as u32) as usize).unwrap();
        let [px, _, pz] = player.pose.block();
        let nearby = animals
            .values()
            .filter(|a| (a.position[0] - px as f32).hypot(a.position[2] - pz as f32) < 64.)
            .count();
        if nearby >= 12 {
            return;
        }
        let (sin, cos) = (roll(360) as f32).to_radians().sin_cos();
        let distance = 29. + roll(12) as f32;
        let x = px + (sin * distance).round() as i32;
        let z = pz + (cos * distance).round() as i32;
        let surface = |x, z| {
            let [x, mut y, z] = self.terrain.safe_spawn([x, 318, z]).block();
            self.terrain.read_blocks(|get| {
                while y > -64 && super::collision::empty(get([x, y - 1, z])) {
                    y -= 1;
                }
            });
            [x, y, z]
        };
        let start = surface(x, z);
        let water = |x, y, z| {
            crate::bedrock::fluids::liquid(self.terrain.get([x, y, z]))
                == Some(crate::bedrock::fluids::Fluid::Water)
        };
        if !self.terrain.populated(start) {
            return;
        }
        let biome = self.terrain.biome_at(start);
        let (species, size) = group(night, biome, water(x, start[1] - 1, z));
        let size = size.min(12 - nearby).min(40 - animals.len());
        for (dx, dz) in [(0, 0), (2, 0), (0, 2), (2, 2)].into_iter().take(size) {
            let [x, y, z] = surface(x + dx, z + dz);
            if !self.terrain.populated([x, y, z]) {
                continue;
            }
            let floor = self.terrain.get([x, y - 1, z]);
            let y = if species == Species::Drowned {
                if !water(x, y - 1, z)
                    || !water(x, y - 2, z)
                    || !matches!(
                        self.terrain.biome_at([x, y, z]),
                        0 | 7 | 10 | 11 | 24 | 40..=47
                    )
                {
                    continue;
                }
                y - 2
            } else {
                if !night && floor != GRASS_BLOCK {
                    continue;
                }
                if super::collision::passable(floor) || super::collision::tall(floor) {
                    continue;
                }
                y
            };
            if night && lit(&self.terrain, [x, y, z]) {
                continue;
            }
            let pos = [x as f32 + 0.5, y as f32, z as f32 + 0.5];
            let close = |p: super::Point| (p[0] - pos[0]).hypot(p[2] - pos[2]);
            if eligible.clone().any(|p| close(p.pose.position) < 24.)
                || animals.values().any(|a| close(a.position) < 1.)
            {
                continue;
            }
            let mut a = Animal::new(species, pos);
            a.adapt(&self.terrain, true);
            if !a.clear(&self.terrain, pos) {
                continue;
            }
            a.yaw = roll(360) as f32;
            let id = self.next_actor.fetch_add(1, Ordering::Relaxed);
            if id <= i32::MAX as u32 {
                animals.insert(id, a);
            }
        }
    }
}
