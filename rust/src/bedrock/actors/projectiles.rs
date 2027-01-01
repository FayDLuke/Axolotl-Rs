//! Short-lived actors. Never accept a client position, velocity, hit target or
//! charge time. Sweep at most 1/8 block between collision checks.
use super::*;
use crate::bedrock::{states, vitals::Cause};

#[derive(Clone, Copy, PartialEq)]
pub(in crate::bedrock) enum Missile {
    Arrow,
    Slowness,
    Trident,
}

pub(super) struct Shot {
    pub(super) name: &'static str,
    pub(super) velocity: Point,
    owner: Uuid,
    actor: u32,
    life: u16,
    gravity: f32,
    damage: f32,
    flame: bool,
    punch: u8,
    monster: Option<Missile>,
    meta: u8,
}

impl Game {
    pub(in crate::bedrock) fn monster_shot(
        &self,
        actor: u32,
        position: Point,
        target: Point,
        missile: Missile,
    ) {
        let mut pool = self.actors.pool.lock().unwrap();
        if pool.len() >= LIMIT {
            return;
        }
        let [dx, dy, dz]: Point = std::array::from_fn(|i| target[i] - position[i]);
        let time = (dx.hypot(dy).hypot(dz) / 1.6).max(1.);
        let velocity = [dx / time, dy / time + 0.025 * (time - 1.), dz / time];
        let shot = Shot {
            name: if missile == Missile::Trident {
                "minecraft:thrown_trident"
            } else {
                "minecraft:arrow"
            },
            velocity,
            owner: Uuid::nil(),
            actor,
            life: 200,
            gravity: 0.05,
            damage: if missile == Missile::Trident { 5. } else { 2. },
            flame: false,
            punch: 0,
            meta: 0,
            monster: Some(missile),
        };
        pool.insert(
            self.next_actor.fetch_add(1, Ordering::Relaxed),
            Actor {
                position,
                yaw: (-dx).atan2(dz).to_degrees(),
                kind: Body::Shot(shot),
            },
        );
        self.emit(
            position,
            Kind::Play(if missile == Missile::Trident {
                "item.trident.throw"
            } else {
                "random.bow"
            }),
            -1,
        );
    }

    // None means the dispenser should eject the item as ordinary loot.
    // Some(false) keeps the stack in the dispenser if the actor pool is full.
    pub(in crate::bedrock) fn dispense(&self, from: Pos, to: Pos, item: Item) -> Option<bool> {
        if item.identifier()? == "tnt" {
            if !self.listeners.is_empty()
                || !(-64..320).contains(&to[1])
                || self.terrain.get(to) != AIR
            {
                return Some(false);
            }
            let mut pool = self.actors.pool.lock().unwrap();
            if pool.len() >= LIMIT {
                return Some(false);
            }
            explosions::prime(self, &mut pool, to, 80, 0);
            return Some(true);
        }
        let (name, speed, gravity, damage) = match item.identifier()? {
            "arrow" if item.meta == 0 => ("minecraft:arrow", 1.1, 0.05, 2.),
            "snowball" => ("minecraft:snowball", 1.1, 0.03, 0.),
            "egg" | "brown_egg" | "blue_egg" => ("minecraft:egg", 1.1, 0.03, 0.),
            "experience_bottle" => ("minecraft:xp_bottle", 0.7, 0.07, 0.),
            "splash_potion" => ("minecraft:splash_potion", 0.5, 0.05, 0.),
            _ => return None,
        };
        let mut pool = self.actors.pool.lock().unwrap();
        if pool.len() >= LIMIT {
            return Some(false);
        }
        let velocity: Point = std::array::from_fn(|i| (to[i] - from[i]) as f32 * speed);
        let position =
            std::array::from_fn(|i| from[i] as f32 + 0.5 + 0.51 * (to[i] - from[i]) as f32);
        let shot = Shot {
            name,
            velocity,
            owner: Uuid::nil(),
            actor: 0,
            life: 200,
            gravity,
            damage,
            flame: false,
            monster: None,
            punch: 0,
            meta: match item.identifier() {
                Some("brown_egg") => 1,
                Some("blue_egg") => 2,
                _ => item.meta,
            },
        };
        pool.insert(
            self.next_actor.fetch_add(1, Ordering::Relaxed),
            Actor {
                position,
                yaw: (-velocity[0]).atan2(velocity[2]).to_degrees(),
                kind: Body::Shot(shot),
            },
        );
        self.emit(position, Kind::Play("random.bow"), -1);
        Some(true)
    }
}
impl Slot {
    pub(in crate::bedrock) fn launch(&mut self, game: &Game, item: Item, strength: f32) -> bool {
        let (name, speed, gravity) = match item.identifier() {
            Some("bow") if strength > 0. => ("minecraft:arrow", strength * 3., 0.05),
            Some("snowball") => ("minecraft:snowball", 1.5, 0.03),
            Some("egg" | "brown_egg" | "blue_egg") => ("minecraft:egg", 1.5, 0.03),
            Some("ender_pearl") => ("minecraft:ender_pearl", 1.5, 0.03),
            Some("experience_bottle") => ("minecraft:xp_bottle", 0.7, 0.07),
            Some("splash_potion") => ("minecraft:splash_potion", 0.5, 0.05),
            _ => return false,
        };
        let bow = strength > 0.;
        let pearl = name == "minecraft:ender_pearl";
        let mut pool = game.actors.pool.lock().unwrap();
        self.inventory_dirty = true;
        if pool.len() >= LIMIT || self.throw_delay > 0 || (pearl && self.pearl_delay > 0) {
            return true;
        }
        if self.finite() {
            if bow {
                if !Arc::make_mut(&mut self.inventory).take_arrow(item.level("infinity") > 0) {
                    return true;
                }
                self.wear_tool(game, false);
            } else {
                Arc::make_mut(&mut self.inventory).consume_held();
            }
        }
        let eye = self.eye_pose();
        let [pitch, yaw, _] = eye.rotation.map(f32::to_radians);
        let velocity = [
            -yaw.sin() * pitch.cos() * speed,
            -pitch.sin() * speed,
            yaw.cos() * pitch.cos() * speed,
        ];
        let power = item.level("power");
        let damage = if bow {
            2. + if power == 0 {
                0.
            } else {
                0.5 * f32::from(power + 1)
            }
        } else {
            0.
        };
        let shot = Shot {
            name,
            velocity,
            owner: self.player.uuid,
            actor: self.actor,
            life: 200,
            gravity,
            damage,
            monster: None,
            punch: item.level("punch"),
            flame: bow && item.level("flame") != 0,
            meta: match item.identifier() {
                Some("brown_egg") => 1,
                Some("blue_egg") => 2,
                _ => item.meta,
            },
        };
        pool.insert(
            game.next_actor.fetch_add(1, Ordering::Relaxed),
            Actor {
                position: eye.position,
                yaw: eye.rotation[1],
                kind: Body::Shot(shot),
            },
        );
        self.throw_delay = 2;
        if pearl {
            self.pearl_delay = 20;
        }
        self.cancel_mining();
        game.emit(eye.position, Kind::Play("random.bow"), -1);
        true
    }
}

impl Shot {
    pub(super) fn metadata(&self, p: &mut Packet) {
        let potion = self.name == "minecraft:splash_potion";
        p.uint(3 + u32::from(potion) + u32::from(self.actor != 0));
        p.raw(&[0, 7, 7]);
        p.ulong(((1u64 << 48) | (1 << 49) | u64::from(self.flame)) << 1);
        if self.actor != 0 {
            p.raw(&[5, 7, 7]);
            p.ulong(u64::from(self.actor) << 1);
        }
        for key in [53, 54] {
            p.raw(&[key, 3, 3]);
            p.float(0.25);
        }
        if potion {
            p.raw(&[36, 1, 1, self.meta, 0]);
        }
    }
    pub(super) fn tick(
        &mut self,
        g: &Game,
        players: &mut Players,
        pos: &mut Point,
        ignitions: &mut Vec<(Pos, i32, u128)>,
    ) -> bool {
        self.life -= 1;
        let speed = self.velocity[0]
            .hypot(self.velocity[1])
            .hypot(self.velocity[2]);
        let steps = (speed * 8.).ceil().max(1.) as u8;
        let damage = (speed * self.damage).ceil();
        for _ in 0..steps {
            let next: Point = std::array::from_fn(|i| pos[i] + self.velocity[i] / f32::from(steps));
            if next[0].abs() > 30_000_000. || next[2].abs() > 30_000_000. || next[1] < -64. {
                return false;
            }
            let id = g.terrain.get(cell(next));
            let solid = !crate::bedrock::mobs::collision::passable(id);
            if self.name == "minecraft:arrow" {
                if fluids::liquid(id) == Some(Fluid::Water) {
                    self.flame = false;
                } else if states::name(id) == Some("fire")
                    || fluids::liquid(id) == Some(Fluid::Lava)
                {
                    self.flame = true;
                }
                if self.flame
                    && explosions::is_tnt(id)
                    && g.listeners.is_empty()
                    && (self.monster.is_none() || g.settings.mob_griefing)
                {
                    ignitions.push((cell(next), id, self.owner.as_u128()));
                }
            }
            if solid {
                if self.monster == Some(Missile::Trident) {
                    g.emit(*pos, Kind::Play("item.trident.hit_ground"), -1);
                } else {
                    self.impact(g, players, *pos);
                }
                return false;
            }
            *pos = next;
            let player = players.values_mut().find(|p| {
                if !p.active
                    || p.dead
                    || !p.finite()
                    || p.actor == self.actor
                    || (damage > 0. && self.monster.is_none() && !g.settings.pvp)
                {
                    return false;
                }
                let [x, y, z] = p.pose.feet();
                (next[0] - x).hypot(next[2] - z) < 0.425
                    && (y - 0.125..=y + p.movement.height() + 0.125).contains(&next[1])
            });
            if let Some(p) = player {
                if damage > 0. && p.hurt(damage, Cause::Projectile) {
                    if self.flame {
                        p.ignite(5);
                    }
                    if self.monster == Some(Missile::Slowness) {
                        p.food_effect(2, 600, 0);
                    }
                }
            } else if !g.projectile_animal(
                next,
                self.velocity,
                self.punch,
                damage,
                self.flame,
                self.actor != 0 && self.monster.is_none(),
                self.actor,
            ) {
                continue;
            }
            self.impact(g, players, next);
            return false;
        }
        let wet = fluids::liquid(g.terrain.get(cell(*pos))) == Some(Fluid::Water);
        if wet {
            self.flame = false;
        }
        self.velocity = self.velocity.map(|v| {
            v * if wet && self.monster != Some(Missile::Trident) {
                0.8
            } else {
                0.99
            }
        });
        self.velocity[1] -= self.gravity;
        self.life > 0
    }
    fn impact(&self, g: &Game, players: &mut Players, pos: Point) {
        match self.name {
            "minecraft:ender_pearl" => {
                let Some(owner) = players.get_mut(&self.owner).filter(|p| {
                    p.actor == self.actor
                        && p.active
                        && !p.dead
                        && p.mode != GameMode::Spectator
                        && p.movement.vehicle.is_none()
                }) else {
                    return;
                };
                let [x, y, z] = cell(pos);
                if !(-64..319).contains(&y)
                    || [y, y + 1].iter().any(|&h| g.terrain.get([x, h, z]) != AIR)
                {
                    return;
                }
                let mut target = owner.pose;
                target.position = [x as f32 + 0.5, y as f32 + EYE_HEIGHT, z as f32 + 0.5];
                owner.teleport(target);
                owner.hurt(5., Cause::Fall);
                g.emit(pos, Kind::Play("mob.endermen.portal"), -1);
            }
            "minecraft:egg" if getrandom::u32().unwrap_or(1) % 8 == 0 => {
                let [x, y, z] = cell(pos);
                let count = if getrandom::u32().unwrap_or(1) % 32 == 0 {
                    4
                } else {
                    1
                };
                for _ in 0..count {
                    g.hatch([x as f32 + 0.5, y as f32, z as f32 + 0.5], self.meta);
                }
            }
            "minecraft:xp_bottle" => {
                let roll = || (getrandom::u32().unwrap_or(0) % 5) as i32;
                g.animal_drops(pos, &[], 3 + roll() + roll());
                g.emit(pos, Kind::Play("random.glass"), -1);
            }
            "minecraft:splash_potion" => {
                g.emit(pos, Kind::Play("random.glass"), -1);
                for player in players.values_mut() {
                    if !player.active
                        || player.dead
                        || player.mode == GameMode::Spectator
                        || (!g.settings.pvp && self.owner != player.player.uuid)
                    {
                        continue;
                    }
                    let [x, y, z] = player.pose.feet();
                    let distance = (pos[0] - x).hypot(pos[2] - z).hypot(pos[1] - y - 0.9);
                    if distance >= 4. {
                        continue;
                    }
                    for &(id, ticks, amp) in Item::effects_for(self.meta).unwrap_or_default() {
                        let duration = ((1. - distance / 4.) * 0.75 * ticks as f32).round() as i32;
                        if ticks == 1 || duration >= 20 {
                            player.food_effect(id, duration.max(1), amp);
                        }
                    }
                }
            }
            "minecraft:arrow" => g.emit(pos, Kind::Play("random.bowhit"), -1),
            "minecraft:thrown_trident" => g.emit(pos, Kind::Play("item.trident.hit"), -1),
            _ => {}
        }
    }
}
