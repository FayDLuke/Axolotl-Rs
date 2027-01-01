//! Overworld hostile AI. See POWERNUKKITX.md for the Java behavior references.
use super::*;
use crate::bedrock::{actors::Missile, environment::Environment, vitals::Cause, world::AIR};
use uuid::Uuid;

pub(super) enum Attack {
    Shot(u32, Point, Point, Missile),
    Blast(Point),
}

impl Animal {
    pub(super) fn monster_loot(&self, looting: u8) -> Vec<Stack> {
        let mut items = Vec::new();
        let mut add = |name: &str, count: u8| {
            if count > 0 {
                items.push(Stack::loose(Item::by_name(name).unwrap(), count));
            }
        };
        let count = || roll(3 + u32::from(looting)) as u8;
        match self.species {
            Species::Spider | Species::CaveSpider => {
                add("string", count());
                if self.hit_by_player > 0 && roll(3) == 0 {
                    add("spider_eye", 1);
                }
            }
            Species::Skeleton | Species::Stray => {
                add("bone", count());
                add("arrow", count());
            }
            Species::Drowned => {
                add("rotten_flesh", count());
                let bonus = u32::from(looting);
                if self.hit_by_player > 0 && roll(1000) < 110 + 20 * bonus {
                    add("copper_ingot", 1);
                }
                if self.trident && roll(1000) < 85 + 10 * bonus {
                    add("trident", 1);
                }
            }
            Species::Creeper => add("gunpowder", count()),
            _ => add("rotten_flesh", count()),
        }
        items
    }

    pub(super) fn hunt(
        &mut self,
        g: &Game,
        players: &mut HashMap<Uuid, Slot>,
        env: Environment,
        id: u32,
    ) -> Option<Attack> {
        let day = !(12000..23000).contains(&env.time.rem_euclid(24000));
        self.motion.attack_delay = self.motion.attack_delay.saturating_sub(1);
        self.motion.goal = None;
        self.motion.steering.look = None;
        self.motion.steering.heading = None;
        self.motion.speed = 0.;
        let spider = matches!(self.species, Species::Spider | Species::CaveSpider);
        if env.difficulty == 0 || (day && spider && self.hit_by_player == 0) {
            return None;
        }
        if day
            && self.species.undead()
            && self.species != Species::Husk
            && self.motion.contact.kind.is_none()
            && self.fire < 20
        {
            let [x, y, z] = self.block();
            if g.terrain
                .read_blocks(|at| (y + 2..320).all(|h| at([x, h, z]) == AIR))
            {
                self.fire = 160;
            }
        }
        let [x, y, z] = self.position;
        let target = players
            .values_mut()
            .filter(|p| p.active && !p.dead && p.finite() && p.vitals.health > 0.)
            .filter_map(|p| {
                let [a, b, c] = p.pose.feet();
                let d = (a - x).hypot(b - y).hypot(c - z);
                (d <= 16.).then_some((d, p))
            })
            .min_by_key(|(d, p)| (d.to_bits(), p.actor));
        let Some((dist, p)) = target else {
            self.fuse = 0;
            return None;
        };
        let origin = [x, y + self.height() * 0.8, z];
        let eye = p.eye_pose().position;
        self.motion.steering.look = Some(eye);
        self.motion.goal = Some(p.pose.feet());
        self.motion.speed = if spider { 0.14 } else { 0.1 };
        let range = match self.species {
            _ if self.species.archer() || self.trident => 15.,
            Species::Creeper if self.fuse > 0 => 7.,
            Species::Creeper => 3.,
            _ => 1.55,
        };
        let steps = (dist * 8.).ceil().max(16.) as i32;
        if dist > range
            || !g.terrain.read_blocks(|at| {
                (1..steps).all(|i| {
                    let cell = std::array::from_fn(|k| {
                        (origin[k] + (eye[k] - origin[k]) * i as f32 / steps as f32).floor() as i32
                    });
                    liquid::passable(at(cell))
                })
            })
        {
            self.fuse = self.fuse.saturating_sub(1);
            return None;
        }
        self.motion.speed = 0.;
        if self.species == Species::Creeper {
            if self.fuse == 0 {
                g.emit(self.position, Kind::Sound("fuse"), -1);
            }
            self.fuse += 1;
            return (self.fuse >= 30).then_some(Attack::Blast(self.position));
        }
        if self.motion.attack_delay > 0 {
            return None;
        }
        if self.species.archer() || self.trident {
            self.motion.attack_delay = match env.difficulty {
                1 => 40,
                3 => 20,
                _ => 30,
            };
            let mut aim = eye;
            aim[1] -= 0.55;
            let projectile = match self.species {
                Species::Drowned => Missile::Trident,
                Species::Stray => Missile::Slowness,
                _ => Missile::Arrow,
            };
            return Some(Attack::Shot(id, origin, aim, projectile));
        }
        self.motion.attack_delay = 20;
        g.emit(self.position, Kind::Animation(id, 4), 0);
        let damage = match (self.species, env.difficulty) {
            (Species::Spider, 1) => 1.,
            (Species::Spider, 3) => 3.,
            (Species::Spider, _) | (_, 1) => 2.,
            (Species::CaveSpider, 3) => 4.,
            (_, 3) => 4.5,
            _ => 3.,
        };
        if p.hurt(damage, Cause::Melee) {
            match self.species {
                Species::Husk => p.food_effect(17, 140, 0),
                Species::CaveSpider if env.difficulty >= 2 => {
                    p.food_effect(19, if env.difficulty == 3 { 300 } else { 140 }, 0)
                }
                _ => {}
            }
        }
        None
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
