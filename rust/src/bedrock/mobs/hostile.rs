//! Overworld hostile AI. See POWERNUKKITX.md for the Java behavior references.
use super::*;
use crate::bedrock::{actors::Missile, environment::Environment, vitals::Cause};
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
        let extra = || roll(1 + u32::from(looting)) as u8;
        let count = || roll(3) as u8 + extra();
        match self.species {
            Species::Spider | Species::CaveSpider => {
                add("string", count());
                if self.hit_by_player > 0 {
                    add("spider_eye", roll(2) as u8 + extra());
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
            }
            Species::Creeper => add("gunpowder", count()),
            _ => {
                add("rotten_flesh", count());
                if self.hit_by_player > 0 && roll(1000) < 25 + 10 * u32::from(looting) {
                    add(["iron_ingot", "carrot", "potato"][roll(3) as usize], 1);
                }
            }
        }
        if self.traits.shell {
            add("nautilus_shell", 1);
        }
        if self.hit_by_player > 0 {
            if let Some(weapon) = self.weapon() {
                if roll(1000) < 85 + 10 * u32::from(looting) {
                    add(weapon, 1);
                }
            }
            for item in self.traits.gear.armor().into_iter().flatten() {
                if roll(1000) < 85 + 10 * u32::from(looting) {
                    items.push(Stack::loose(item, 1));
                }
            }
            if self.species == Species::Stray && roll(2) as u8 + extra() > 0 {
                let mut tipped = Item::by_name("arrow").unwrap();
                tipped.meta = 19;
                items.push(Stack::loose(tipped, 1));
            }
        }
        items
    }

    fn roam(&mut self) {
        self.motion.target = None;
        self.motion.unseen = 0;
        self.fuse = 0;
        if self.motion.decision == 0 {
            self.motion.decision = 20 + roll(61) as u8;
            self.motion.steering.heading =
                (roll(3) == 0).then(|| self.yaw + roll(181) as f32 - 90.);
        } else {
            self.motion.decision -= 1;
        }
        if self.motion.steering.heading.is_some() {
            self.motion.speed = self.species.movement() * 0.33 * 0.8;
        }
    }

    pub(super) fn hunt(
        &mut self,
        g: &Game,
        players: &mut HashMap<Uuid, Slot>,
        env: Environment,
        id: u32,
    ) -> Option<Attack> {
        // Only a visible, in-range target can keep a draw in progress.
        let draw = self.motion.draw.take();
        let day = !(12000..23000).contains(&env.time.rem_euclid(24000));
        self.motion.attack_delay = self.motion.attack_delay.saturating_sub(1);
        self.motion.leap = self.motion.leap.saturating_sub(1);
        self.motion.goal = None;
        self.motion.steering.look = None;
        self.motion.speed = 0.;
        if env.difficulty == 0 {
            return None;
        }
        if self.traits.ignited {
            self.fuse += 1;
            return (self.fuse >= 30).then_some(Attack::Blast(self.position));
        }
        let spider = self.species.spider();
        let [x, y, z] = self.position;
        let origin = [x, y + self.height() * 0.8, z];
        let exposed = || {
            let [a, b, c] = origin.map(|v| v.floor() as i32);
            g.terrain
                .read_blocks(|at| (b + 1..320).all(|h| super::collision::passable(at([a, h, c]))))
        };
        if day
            && self.species.undead()
            && self.species != Species::Husk
            && self.motion.contact.kind.is_none()
            && self.fire < 20
            && exposed()
            && !self.traits.gear.shade()
        {
            self.fire = 160;
        }
        if spider && self.hit_by_player == 0 && self.motion.target.is_none() {
            if self.motion.light_check == 0 {
                self.motion.bright =
                    (day && exposed()) || super::spawning::lit(&g.terrain, self.block());
                self.motion.light_check = 10;
            }
            self.motion.light_check -= 1;
            if self.motion.bright {
                self.roam();
                return None;
            }
        }
        let sight = match self.species {
            Species::Zombie | Species::Husk => 35.,
            Species::Drowned => 20.,
            _ => 16.,
        };
        let previous = self.motion.target;
        let target = players
            .values_mut()
            .filter(|p| p.active && !p.dead && p.finite() && p.vitals.health > 0.)
            .filter_map(|p| {
                let [a, b, c] = p.pose.feet();
                let dist = (a - x).hypot(b - y).hypot(c - z);
                if dist > sight {
                    return None;
                }
                if self.species == Species::Drowned
                    && day
                    && self.hit_by_player == 0
                    && ![
                        b + 0.01,
                        b + p.movement.height() * 0.5,
                        b + p.movement.eye_height(),
                    ]
                    .into_iter()
                    .any(|h| {
                        let cell = [a.floor() as i32, h.floor() as i32, c.floor() as i32];
                        let block = g.terrain.get(cell);
                        crate::bedrock::fluids::liquid(block)
                            == Some(crate::bedrock::fluids::Fluid::Water)
                            && h < crate::bedrock::fluids::surface(cell[1], block)
                    })
                {
                    return None;
                }
                let eye = p.eye_pose().position;
                let steps = (dist * 8.).ceil().max(16.) as i32;
                let visible = g.terrain.read_blocks(|at| {
                    // The ray advances in eighths of a block. Query each cell once.
                    let mut previous = None;
                    (1..steps).all(|i| {
                        let cell = std::array::from_fn(|k| {
                            (origin[k] + (eye[k] - origin[k]) * i as f32 / steps as f32).floor()
                                as i32
                        });
                        previous.replace(cell) == Some(cell) || super::collision::passable(at(cell))
                    })
                });
                // Remember a target briefly around corners. Never attack through walls.
                let known = previous == Some(p.actor);
                (visible || (known && self.motion.unseen < 60))
                    .then_some((!visible, !known, dist, p))
            })
            .min_by_key(|(hidden, new, d, p)| (*hidden, *new, d.to_bits(), p.actor));
        let Some((hidden, _, dist, p)) = target else {
            self.roam();
            return None;
        };
        self.motion.target = Some(p.actor);
        self.motion.unseen = if hidden { self.motion.unseen + 1 } else { 0 };
        self.motion.steering.look = Some(p.eye_pose().position);
        self.motion.steering.heading = None;
        self.motion.goal = Some(p.pose.feet());
        self.motion.speed = self.movement()
            * 0.33
            * if spider || self.species == Species::Creeper {
                1.25
            } else {
                1.
            };
        let bow = self.species.archer() && !self.motion.contact.submerged;
        let trident = self.species == Species::Drowned && self.trident;
        let range = match self.species {
            _ if bow => 15.,
            _ if trident => 10.,
            Species::Creeper if self.fuse > 0 => 6.,
            Species::Creeper => 2.5,
            _ => 1.55,
        };
        if hidden || dist > range {
            self.fuse = self.fuse.saturating_sub(1);
            if !hidden
                && spider
                && self.motion.grounded
                && self.motion.leap == 0
                && (2.0..=4.0).contains(&dist)
                && roll(5) == 0
            {
                self.motion.falling = 0.48;
                self.motion.leap = 20;
            }
            if spider && self.motion.leap > 12 {
                self.motion.speed = 0.32;
            }
            return None;
        }
        self.motion.speed = 0.;
        if self.species == Species::Creeper {
            if self.fuse == 0 {
                self.sound(g, "fuse");
            }
            self.fuse += 1;
            return (self.fuse >= 30).then_some(Attack::Blast(self.position));
        }
        if self.motion.attack_delay > 0 {
            return None;
        }
        if bow || trident {
            const DRAW_TICKS: u8 = 20;
            let held = draw
                .filter(|(actor, _)| *actor == p.actor)
                .map_or(0, |(_, ticks)| ticks);
            if held < DRAW_TICKS {
                self.motion.draw = Some((p.actor, held + 1));
                return None;
            }
            // The next draw counts towards the interval between shots.
            let interval = if trident {
                g.emit(self.position, Kind::ArmSwing(id), 0);
                20 + roll(41) as u8
            } else if env.difficulty == 3 {
                40
            } else {
                60
            };
            self.motion.attack_delay = (interval - DRAW_TICKS).max(1);
            let mut aim = p.eye_pose().position;
            aim[1] -= 0.55;
            let projectile = match self.species {
                Species::Drowned => Missile::Trident,
                Species::Stray => Missile::Slowness,
                _ => Missile::Arrow,
            };
            return Some(Attack::Shot(id, origin, aim, projectile));
        }
        self.motion.attack_delay = 20;
        g.emit(self.position, Kind::ArmSwing(id), 0);
        let base: f32 = if spider || self.species == Species::Skeleton {
            2.
        } else {
            3.
        };
        let base = self.armed_damage(base);
        let damage = match env.difficulty {
            1 => (base * 0.5 + 1.).min(base),
            3 => base * 1.5,
            _ => base,
        };
        if p.hurt(damage, Cause::Melee) {
            p.push_from(
                crate::bedrock::Pose {
                    position: self.position,
                    rotation: [0.; 3],
                },
                0,
            );
            match self.species {
                Species::Husk => p.food_effect(17, 600, 0),
                Species::Stray => p.food_effect(2, 200, 0),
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
    use crate::bedrock::world::AIR;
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
