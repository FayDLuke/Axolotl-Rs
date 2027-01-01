//! Steering and physics for living mobs. See navigation.rs for routes.
use super::{roll, Animal, Game, GameMode, HashMap, Point, Slot, Species};
use crate::bedrock::{
    world::{AIR, GRASS_BLOCK},
    Terrain,
};

#[derive(Default)]
pub(super) struct Motion {
    pub(super) active: bool,
    pub(super) grounded: bool,
    pub(super) grazing: u8,
    falling: f32,
    descent: f32,
    pub(super) goal: Option<Point>,
    pub(super) route: super::navigation::Route,
    impulse: f32,
    panic: u8,
    decision: u8,
    pub(super) speed: f32,
    pub(super) attack_delay: u8,
    quiet: u16,
}

impl Motion {
    pub(super) fn stop(&mut self) {
        self.impulse = 0.;
        self.speed = 0.;
        self.decision = 0;
    }

    pub(super) fn new() -> Self {
        // Give viewers a short stationary spawn before the first decision.
        Self {
            decision: 10,
            ..Default::default()
        }
    }
}

impl Animal {
    pub(super) fn clearance(&self) -> f32 {
        if self.seat.rider.is_some() {
            super::SEAT + 1.8
        } else {
            self.height()
        }
    }

    pub(super) fn clear(&self, terrain: &Terrain, [x, y, z]: Point) -> bool {
        let top = y + self.clearance();
        if x.abs() > 30_000_000. || z.abs() > 30_000_000. || y < -64. || top > 320. {
            return false;
        }
        let half = self.species.radius() * self.scale();
        let blocks = |v: f32| (v - half).floor() as i32..=(v + half - 0.0001).floor() as i32;
        for bx in blocks(x) {
            for bz in blocks(z) {
                // Fences and walls extend half a block above their own cell.
                if y - y.floor() < 0.5
                    && super::navigation::tall(terrain.get([bx, y.floor() as i32 - 1, bz]))
                {
                    return false;
                }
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
        self.motion.route.reset();
        self.motion.goal = None;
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
        self.motion.goal = None;
        let target = players
            .values()
            .filter(|p| {
                p.active
                    && !p.dead
                    && p.mode != GameMode::Spectator
                    && self.seat.rider.is_none_or(|(_, actor)| actor != p.actor)
            })
            .filter_map(|p| {
                let [a, b, c] = p.pose.feet();
                let d = (a - x).powi(2) + (b - y).powi(2) + (c - z).powi(2);
                if d > 64. {
                    return None;
                }
                let held = p.inventory.hand().stack.item.equipment_name();
                let bait = self.life.love == 0
                    && (self.species.likes(held)
                        || (self.species == Species::Pig && held == Some(super::riding::STICK)));
                Some((!bait, d.to_bits(), p.actor, a, b, c))
            })
            .min_by_key(|t| (t.0, t.1, t.2));
        if let Some((watch, _, _, a, b, c)) = target {
            if !watch || (self.life.target.is_none() && roll(4) == 0) {
                self.yaw = (x - a).atan2(c - z).to_degrees();
                self.motion.speed = if !watch && (a - x).hypot(c - z) > 1.6 {
                    0.11
                } else {
                    0.
                };
                self.motion.goal = (!watch).then_some([a, b, c]);
                self.motion.decision = 4;
                return;
            }
        }
        if let Some([a, b, c]) = self.life.target {
            self.yaw = (x - a).atan2(c - z).to_degrees();
            self.motion.speed = if (a - x).hypot(c - z) > 1.2 { 0.1 } else { 0. };
            self.motion.goal = Some([a, b, c]);
            self.motion.decision = 3;
            return;
        }
        if self.species == Species::Sheep
            && self.life.love == 0
            && self.grass(terrain)
            && roll(if self.baby() {
                3
            } else if self.sheared {
                6
            } else {
                50
            }) == 0
        {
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

    pub(super) fn nearby(&self, players: &HashMap<uuid::Uuid, Slot>) -> bool {
        let [x, _, z] = self.position;
        players.values().any(|p| {
            p.active
                && (p.pose.position[0] - x).abs() <= 64.
                && (p.pose.position[2] - z).abs() <= 64.
        })
    }

    pub(super) fn step(&mut self, game: &Game, players: &HashMap<uuid::Uuid, Slot>) {
        let [x, y, z] = self.position;
        if !self.nearby(players) {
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
        if self.species == Species::Chicken {
            self.motion.falling = self.motion.falling.max(-0.12);
        }
        let next = [x, y + self.motion.falling, z];
        if next[1] < -64. || self.clear(terrain, next) {
            self.motion.descent += (y - next[1]).max(0.);
            self.position = next;
            self.motion.grounded = false;
        } else {
            self.motion.grounded = self.motion.falling < 0.;
            if self.motion.grounded {
                // A fall can cross both an integer and a half-block boundary
                // in the same tick. Land on the actual support in that interval.
                let mut landing = (y * 2.).floor() * 0.5;
                if landing - 0.5 >= next[1] && self.clear(terrain, [x, landing - 0.5, z]) {
                    landing -= 0.5;
                }
                self.position[1] = landing;
                let damage = (self.motion.descent + y - landing - 3.0001).ceil();
                self.motion.descent = 0.;
                if damage > 0. && self.species != Species::Chicken {
                    self.damage(game, damage, 0);
                    if self.dying != 0 {
                        return;
                    }
                }
            }
            self.motion.falling = 0.;
        }

        if self.species.hostile() {
            if let Some([a, _, c]) = self.motion.goal {
                self.yaw = (x - a).atan2(c - z).to_degrees();
            }
        } else if let Some((yaw, speed)) = self.seat.drive {
            self.motion.goal = None;
            self.yaw = yaw;
            self.motion.speed = speed;
            self.motion.decision = 0;
        } else if let Some([a, b, c]) = self.life.target.filter(|_| self.holder.is_some()) {
            self.yaw = (x - a).atan2(c - z).to_degrees();
            self.motion.speed = if (a - x).hypot(c - z) > 6. {
                0.28
            } else {
                0.15
            };
            self.motion.goal = Some([a, b, c]);
            self.motion.grazing = 0;
            self.motion.decision = 0;
        } else if self.motion.panic > 0 || self.fire > 0 {
            self.motion.goal = None;
            self.motion.panic = self.motion.panic.saturating_sub(1);
            self.motion.speed = match self.species {
                Species::Sheep => 0.16,
                Species::Cow => 0.14,
                Species::Pig | Species::Chicken => 0.12,
                _ => 0.,
            };
        } else if self.motion.grazing > 0 {
            self.motion.grazing -= 1;
            if self.motion.grazing == 0 && self.grass(terrain) {
                let [bx, by, bz] = self.block();
                if !game.settings.mob_griefing
                    || terrain.change([bx, by - 1, bz], GRASS_BLOCK, crate::bedrock::world::DIRT)
                {
                    self.sheared = false;
                    self.grow(terrain, 1200);
                    game.emit([x, y - 0.5, z], super::Kind::Level(2001), GRASS_BLOCK);
                }
            }
            return;
        } else if self.motion.decision == 0 {
            self.decide(terrain, players);
        } else {
            self.motion.decision -= 1;
        }

        let mut speed = self.motion.speed + self.motion.impulse;
        if let Some(goal) = self.motion.goal {
            let [a, c] = self
                .motion
                .route
                .waypoint(self.position, goal)
                .unwrap_or([goal[0], goal[2]]);
            self.yaw = (x - a).atan2(c - z).to_degrees();
            speed = speed.min((a - x).hypot(c - z));
        } else {
            self.motion.route.reset();
        }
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
            // Stop ordinary wandering at a drop higher than three blocks.
            if self.motion.grounded
                && self.seat.drive.is_none()
                && self.motion.impulse == 0.
                && (1..=4).all(|dy| {
                    terrain.get([
                        target[0].floor() as i32,
                        target[1].floor() as i32 - dy,
                        target[2].floor() as i32,
                    ]) == AIR
                })
            {
                self.reroute(terrain);
                return;
            }
            self.position = target;
        } else if self.motion.grounded
            && self.clear(terrain, [x, y + 1., z])
            && self.clear(terrain, [target[0], y + 1., target[2]])
        {
            self.motion.falling = 0.5;
            self.motion.grounded = false;
        } else if self.motion.grounded {
            self.reroute(terrain);
            if self.motion.goal.is_none() {
                self.yaw += 100. + roll(160) as f32;
            }
        }
    }
}

// Resolve horizontal overlap softly. Leave controlled seats fixed and
// validate each nudge against terrain, including the baby's smaller box.
pub(super) fn separate(animals: &mut super::BTreeMap<u32, Animal>, terrain: &Terrain) {
    let bodies: Vec<_> = animals
        .iter()
        .filter(|(_, a)| a.dying == 0 && a.motion.active)
        .map(|(&id, a)| (id, a.position, a.height(), a.species.radius() * a.scale()))
        .collect();
    for &(id, [x, y, z], height, radius) in &bodies {
        let a = animals.get_mut(&id).unwrap();
        if a.seat.rider.is_some() {
            continue;
        }
        let mut push = [0., 0.];
        for &(other, [ox, oy, oz], h, r) in &bodies {
            if other == id || oy >= y + height || oy + h <= y {
                continue;
            }
            let dx = x - ox;
            let dz = z - oz;
            if dx.abs() >= radius + r || dz.abs() >= radius + r {
                continue;
            }
            let d = dx.hypot(dz);
            if d < 0.0001 {
                push[0] += if id < other { -0.04 } else { 0.04 };
            } else if d < radius + r {
                let force = ((radius + r - d) * 0.5).min(0.04) / d;
                push[0] += dx * force;
                push[1] += dz * force;
            }
        }
        if push != [0., 0.] {
            let next = [
                x + push[0].clamp(-0.08, 0.08),
                y,
                z + push[1].clamp(-0.08, 0.08),
            ];
            if a.clear(terrain, next) {
                a.position = next;
            }
        }
    }
}
