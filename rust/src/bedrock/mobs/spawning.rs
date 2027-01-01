//! Periodic day and night spawning on exposed grass in the flat Overworld.
//! Avoid spawning in sight of very close players, under roofs, or in pens
//! already occupied by animals. Leave room for summoning and breeding.
use super::{life, roll, Animal, BTreeMap, Game, GameMode, HashMap, Ordering, Slot, Species};
use crate::bedrock::world::GRASS_BLOCK;
use uuid::Uuid;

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
        let species = if night {
            [
                Species::Zombie,
                Species::Spider,
                Species::Skeleton,
                Species::Creeper,
            ][roll(4) as usize]
        } else {
            [Species::Cow, Species::Sheep, Species::Pig, Species::Chicken][roll(4) as usize]
        };
        let size = (2 + roll(3) as usize)
            .min(12 - nearby)
            .min(40 - animals.len());
        for (dx, dz) in [(0, 0), (2, 0), (0, 2), (2, 2)].into_iter().take(size) {
            let [x, y, z] = self.terrain.safe_spawn([x + dx, 318, z + dz]).block();
            let water = |h| {
                crate::bedrock::fluids::liquid(self.terrain.get([x, h, z]))
                    == Some(crate::bedrock::fluids::Fluid::Water)
            };
            let (species, y) = if night && water(y - 1) && water(y - 2) {
                (Species::Drowned, y - 2)
            } else if self.terrain.get([x, y - 1, z]) == GRASS_BLOCK {
                (species, y)
            } else {
                continue;
            };
            let pos = [x as f32 + 0.5, y as f32, z as f32 + 0.5];
            let close = |p: super::Point| (p[0] - pos[0]).hypot(p[2] - pos[2]);
            if eligible.clone().any(|p| close(p.pose.position) < 24.)
                || animals.values().any(|a| close(a.position) < 1.)
            {
                continue;
            }
            let mut a = Animal::new(species, pos);
            if !night && dx != 0 && roll(20) == 0 {
                a.life.growth = life::GROW;
            }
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
