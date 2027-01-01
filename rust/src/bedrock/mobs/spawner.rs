//! Egg-configured spawners. PowerNukkitX BlockEntityMobSpawner defaults.
use super::{
    roll, spawning, Animal, BTreeMap, Game, GameMode, HashMap, Ordering, Pos, Slot, Species, LIMIT,
};
use crate::bedrock::{environment::Environment, wire::Packet, world::GRASS_BLOCK};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(super) const MAX: usize = 256;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spawner {
    pub pos: Pos,
    pub species: Species,
    pub delay: u16,
}

impl Spawner {
    pub fn packet(self) -> Packet {
        let mut p = Packet::new(0x38);
        for n in self.pos {
            p.int(n);
        }
        p.raw(&[10, 0, 8]);
        p.string("id");
        p.string("MobSpawner");
        p.raw(&[8]);
        p.string("EntityIdentifier");
        p.string(self.species.name());
        for (name, n) in ["x", "y", "z"].into_iter().zip(self.pos) {
            p.raw(&[3]);
            p.string(name);
            p.int(n);
        }
        p.raw(&[2]);
        p.string("Delay");
        p.raw(&self.delay.to_le_bytes());
        p.raw(&[0]);
        p
    }
}

impl Game {
    pub(in crate::bedrock) fn configure_spawner(&self, pos: Pos, egg: &str) -> bool {
        let Some(kind) = Species::egg_type(egg) else {
            return false;
        };
        let mut all = self.animals.spawners.lock().unwrap();
        if (all.len() >= MAX && !all.contains_key(&pos))
            || spawning::block(self.terrain.get(pos)) != Some("mob_spawner")
        {
            return false;
        }
        all.insert(
            pos,
            Spawner {
                pos,
                species: kind,
                delay: 20,
            },
        );
        true
    }

    pub(super) fn tick_spawners(
        &self,
        env: Environment,
        pool: &mut BTreeMap<u32, Animal>,
        players: &HashMap<Uuid, Slot>,
    ) {
        let mut all = self.animals.spawners.lock().unwrap();
        all.retain(|&[x, y, z], s| {
            if spawning::block(self.terrain.get(s.pos)) != Some("mob_spawner") {
                return false;
            }
            let hostile = s.species.hostile();
            if pool.len() >= LIMIT
                || (hostile && env.difficulty == 0)
                || !players.values().any(|p| {
                    let [a, b, c] = p.pose.feet();
                    p.active
                        && !p.dead
                        && p.mode != GameMode::Spectator
                        && (x as f32 + 0.5 - a)
                            .hypot(y as f32 + 0.5 - b)
                            .hypot(z as f32 + 0.5 - c)
                            <= 16.
                })
            {
                return true;
            }
            s.delay = s.delay.saturating_sub(1);
            if s.delay > 0 {
                return true;
            }
            s.delay = 200 + roll(601) as u16;
            let mut nearby = pool
                .values()
                .filter(|a| {
                    let [i, j, k] = a.block();
                    a.species == s.species
                        && i.abs_diff(x) <= 4
                        && j.abs_diff(y) <= 4
                        && k.abs_diff(z) <= 4
                })
                .count();
            let day = !(12000..23000).contains(&env.time.rem_euclid(24000));
            for _ in 0..4 {
                if pool.len() >= LIMIT || nearby >= 6 {
                    break;
                }
                let i = x + roll(9) as i32 - 4;
                let j = y + roll(3) as i32 - 1;
                let k = z + roll(9) as i32 - 4;
                let below = self.terrain.get([i, j - 1, k]);
                if super::collision::passable(below)
                    || super::collision::tall(below)
                    || !super::collision::empty(self.terrain.get([i, j, k]))
                {
                    continue;
                }
                let sky = day
                    && self.terrain.read_blocks(|at| {
                        (j + 1..320).all(|h| super::collision::passable(at([i, h, k])))
                    });
                let bright = sky || spawning::lit(&self.terrain, [i, j, k]);
                if hostile == bright || (!hostile && below != GRASS_BLOCK) {
                    continue;
                }
                let pos = [i as f32 + 0.5, j as f32, k as f32 + 0.5];
                let mut a = Animal::new(s.species, pos);
                a.adapt(&self.terrain, true);
                if !a.clear(&self.terrain, pos)
                    || pool.values().any(|b| {
                        let [u, v, w] = b.position;
                        (u - pos[0]).hypot(w - pos[2]) < a.radius() + b.radius()
                            && v < pos[1] + a.height()
                            && v + b.height() > pos[1]
                    })
                {
                    continue;
                }
                let id = self.next_actor.fetch_add(1, Ordering::Relaxed);
                if id > i32::MAX as u32 {
                    break;
                }
                pool.insert(id, a);
                nearby += 1;
            }
            true
        });
    }
}
