//! Overworld melee mobs. Shared collision/pathfinding with passive mobs.
//! Target selection and cooldowns follow the PNX nearest-target sensor and
//! MeleeAttackExecutor. No targeting Creative or Spectator players.
use super::*;
use crate::bedrock::{environment::Environment, vitals::Cause, world::AIR};
use uuid::Uuid;

impl Animal {
    pub(super) fn monster_loot(&self, looting: u8) -> Vec<Stack> {
        let spider = self.species == Species::Spider;
        let mut items = Vec::new();
        let count = roll(3 + u32::from(looting)) as u8;
        if count != 0 {
            let drop = if spider { "string" } else { "rotten_flesh" };
            items.push(Stack::loose(Item::by_name(drop).unwrap(), count));
        }
        if spider && self.hit_by_player > 0 && roll(3) == 0 {
            items.push(Stack::loose(Item::by_name("spider_eye").unwrap(), 1));
        }
        items
    }
    pub(super) fn hunt(
        &mut self,
        g: &Game,
        players: &mut HashMap<Uuid, Slot>,
        env: Environment,
        id: u32,
    ) {
        let day = !(12000..23000).contains(&env.time.rem_euclid(24000));
        self.motion.attack_delay = self.motion.attack_delay.saturating_sub(1);
        self.motion.goal = None;
        self.motion.speed = 0.;
        if day && self.species == Species::Spider && self.hit_by_player == 0 {
            return;
        }
        if day && self.species == Species::Zombie && self.fire < 20 {
            let [x, y, z] = self.block();
            if g.terrain
                .read_blocks(|at| (y + 2..320).all(|h| at([x, h, z]) == AIR))
            {
                self.fire = 160;
            }
        }
        let [x, y, z] = self.position;
        let Some((dist, p)) = players
            .values_mut()
            .filter(|p| p.active && !p.dead && p.finite() && p.vitals.health > 0.)
            .filter_map(|p| {
                let [a, b, c] = p.pose.feet();
                let d = (a - x).hypot(b - y).hypot(c - z);
                (d <= 16.).then_some((d, p))
            })
            .min_by_key(|(d, p)| (d.to_bits(), p.actor))
        else {
            return;
        };
        let target = p.pose.feet();
        self.motion.goal = Some(target);
        if dist > 1.55 {
            self.motion.speed = if self.species == Species::Spider {
                0.14
            } else {
                0.1
            };
            return;
        }
        if self.motion.attack_delay > 0 {
            return;
        }
        let origin = [x, y + self.height() * 0.7, z];
        let eye = p.eye_pose().position;
        let visible = g.terrain.read_blocks(|at| {
            (1..16).all(|i| {
                let point = std::array::from_fn(|k| {
                    (origin[k] + (eye[k] - origin[k]) * i as f32 / 16.).floor() as i32
                });
                at(point) == AIR
            })
        });
        if !visible {
            return;
        }
        self.motion.attack_delay = 20;
        g.emit(self.position, Kind::Animation(id, 4), 0);
        let damage = match (self.species, env.difficulty) {
            (_, 0) => return,
            (Species::Spider, 1) => 1.,
            (Species::Spider, 3) => 3.,
            (Species::Spider, _) | (_, 1) => 2.,
            (_, 3) => 4.5,
            _ => 3.,
        };
        if p.hurt(damage, Cause::Melee) && self.species == Species::Husk {
            p.food_effect(17, 140, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn night_spawn_obeys_difficulty_and_properties() -> anyhow::Result<()> {
        let mut g = super::super::tests::setup()?;
        g.settings.spawn_animals = false;
        let mut players = g.players.lock().unwrap();
        g.terrain.environment.lock().unwrap().time = 15000;
        g.animals.spawn_ticks.store(399, Ordering::Relaxed);
        g.tick_animals(&mut players);
        {
            let pool = g.animals.actors.lock().unwrap();
            assert!(!pool.is_empty() && pool.values().all(|a| a.species.hostile()));
        }
        g.terrain.environment.lock().unwrap().difficulty = 0;
        g.tick_animals(&mut players);
        assert!(g.animals.actors.lock().unwrap().is_empty());
        Ok(())
    }
    #[test]
    fn husk_checks_walls_and_survival_before_attacking() -> anyhow::Result<()> {
        let g = super::super::tests::setup()?;
        g.summon(None, "husk 0.5 4 2.0").unwrap();
        let mut players = g.players.lock().unwrap();
        let p = players.get_mut(&Uuid::nil()).unwrap();
        p.damage.protection = 0;
        let wall = [0, 5, 1];
        g.terrain.change(wall, AIR, crate::bedrock::world::DIRT);
        g.tick_animals(&mut players);
        assert_eq!(players[&Uuid::nil()].vitals.health, 20.);
        g.terrain.change(wall, crate::bedrock::world::DIRT, AIR);
        players.get_mut(&Uuid::nil()).unwrap().mode = GameMode::Creative;
        g.tick_animals(&mut players);
        assert_eq!(players[&Uuid::nil()].vitals.health, 20.);
        players.get_mut(&Uuid::nil()).unwrap().mode = GameMode::Survival;
        g.tick_animals(&mut players);
        assert!(players[&Uuid::nil()].vitals.health < 20.);
        assert_eq!(players[&Uuid::nil()].effects.level(17), 1.);
        Ok(())
    }
}
