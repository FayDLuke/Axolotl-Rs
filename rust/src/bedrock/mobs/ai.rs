//! Small flat-world steering model using the PNX species' food preferences,
//! player sensor radius and panic/roam priorities. No pathfinder or chunk loads.
use super::{roll, Animal, Game, GameMode, HashMap, Point, Slot, Species};
use crate::bedrock::{
    world::{AIR, GRASS_BLOCK},
    Terrain,
};

#[derive(Default)]
pub(super) struct Motion {
    pub(super) grounded: bool,
    pub(super) grazing: u8,
    falling: f32,
    impulse: f32,
    panic: u8,
    decision: u8,
    speed: f32,
    quiet: u16,
}

impl Motion {
    pub(super) fn new() -> Self {
        // Give viewers a short stationary spawn before the first decision.
        Self {
            decision: 10,
            ..Default::default()
        }
    }
}

impl Animal {
    pub(super) fn clear(&self, terrain: &Terrain, [x, y, z]: Point) -> bool {
        let top = y + self.species.height();
        if x.abs() > 30_000_000. || z.abs() > 30_000_000. || y < -64. || top > 320. {
            return false;
        }
        let blocks = |v: f32| (v - 0.45).floor() as i32..=(v + 0.4499).floor() as i32;
        for bx in blocks(x) {
            for bz in blocks(z) {
                for by in y.floor() as i32..=(top - 0.0001).floor() as i32 {
                    if terrain.get([bx, by, bz]) != AIR {
                        return false;
                    }
                }
            }
        }
        true
    }

    pub(super) fn flee(&mut self, from: Point, knockback: u8) {
        let [x, _, z] = self.position;
        self.yaw = (from[0] - x).atan2(z - from[2]).to_degrees();
        self.motion.grazing = 0;
        self.motion.panic = 40;
        self.motion.decision = 0;
        self.motion.falling = 0.25;
        self.motion.impulse = 0.22 + 0.2 * f32::from(knockback);
    }

    fn grass(&self, terrain: &Terrain) -> bool {
        let [x, y, z] = self.block();
        self.motion.grounded && terrain.get([x, y - 1, z]) == GRASS_BLOCK
    }

    fn decide(&mut self, terrain: &Terrain, players: &HashMap<uuid::Uuid, Slot>) {
        let [x, y, z] = self.position;
        let target = players
            .values()
            .filter(|p| p.active && !p.dead && p.mode != GameMode::Spectator)
            .filter_map(|p| {
                let [a, b, c] = p.pose.feet();
                let d = (a - x).powi(2) + (b - y).powi(2) + (c - z).powi(2);
                if d > 64. {
                    return None;
                }
                let bait = self
                    .species
                    .likes(p.inventory.hand().stack.item.equipment_name());
                Some((!bait, d.to_bits(), p.actor, a, c))
            })
            .min_by_key(|t| (t.0, t.1, t.2));
        if let Some((watch, _, _, a, c)) = target {
            if !watch || roll(4) == 0 {
                self.yaw = (x - a).atan2(c - z).to_degrees();
                self.motion.speed = if !watch && (a - x).hypot(c - z) > 1.6 {
                    0.11
                } else {
                    0.
                };
                self.motion.decision = 4;
                return;
            }
        }
        if self.sheared && self.grass(terrain) && roll(6) == 0 {
            self.motion.grazing = 40;
            self.motion.speed = 0.;
            return;
        }
        if roll(3) == 0 {
            self.motion.speed = 0.;
        } else {
            self.yaw = roll(360) as f32;
            self.motion.speed = if self.species == Species::Pig {
                0.065
            } else {
                0.055
            };
        }
        self.motion.decision = 12 + roll(29) as u8;
    }

    pub(super) fn step(&mut self, game: &Game, players: &HashMap<uuid::Uuid, Slot>) {
        let [x, y, z] = self.position;
        if !players.values().any(|p| {
            p.active
                && (p.pose.position[0] - x).abs() <= 64.
                && (p.pose.position[2] - z).abs() <= 64.
        }) {
            return;
        }
        let terrain = &game.terrain;
        if self.motion.quiet == 0 {
            self.motion.quiet = 100 + roll(200) as u16;
        } else {
            self.motion.quiet -= 1;
            if self.motion.quiet == 0 {
                self.sound(game, "ambient");
            }
        }

        self.motion.falling = (self.motion.falling - 0.08).max(-0.9);
        let next = [x, y + self.motion.falling, z];
        if next[1] < -64. || self.clear(terrain, next) {
            self.position = next;
            self.motion.grounded = false;
        } else {
            self.motion.grounded = self.motion.falling < 0.;
            if self.motion.grounded {
                self.position[1] = y.floor();
            }
            self.motion.falling = 0.;
        }

        if self.motion.panic > 0 {
            self.motion.panic -= 1;
            self.motion.speed = match self.species {
                Species::Sheep => 0.16,
                Species::Cow => 0.14,
                Species::Pig => 0.12,
            };
        } else if self.motion.grazing > 0 {
            self.motion.grazing -= 1;
            if self.motion.grazing == 0 && self.grass(terrain) {
                self.sheared = false;
            }
            return;
        } else if self.motion.decision == 0 {
            self.decide(terrain, players);
        } else {
            self.motion.decision -= 1;
        }

        let speed = self.motion.speed + self.motion.impulse;
        self.motion.impulse *= 0.55;
        if self.motion.impulse < 0.003 {
            self.motion.impulse = 0.;
        }
        if speed == 0. {
            return;
        }
        let (sin, cos) = self.yaw.to_radians().sin_cos();
        let target = [x - speed * sin, self.position[1], z + speed * cos];
        if self.clear(terrain, target) {
            self.position = target;
        } else {
            self.motion.impulse = 0.;
            self.motion.speed = 0.;
            self.motion.decision = 0;
            self.yaw += 100. + roll(160) as f32;
        }
    }
}
