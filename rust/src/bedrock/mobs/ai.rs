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
    pub(super) climbing: bool,
    pub(super) leap: u8,
    pub(super) target: Option<u32>,
    pub(super) unseen: u8,
    pub(super) idle: u16,
    pub(super) light_check: u8,
    pub(super) bright: bool,
    pub(super) grazing: u8,
    pub(super) falling: f32,
    descent: f32,
    pub(super) contact: super::liquid::Contact,
    pub(super) underwater: u16,
    escape: Option<Point>,
    seek: u8,
    pub(super) goal: Option<Point>,
    pub(super) route: super::navigation::Route,
    pub(super) steering: super::locomotion::Steering,
    roaming: u8,
    pub(super) panic: u8,
    pub(super) decision: u8,
    pub(super) speed: f32,
    pub(super) attack_delay: u8,
    // Target actor and uninterrupted ticks spent drawing a bow or trident.
    pub(super) draw: Option<(u32, u8)>,
    pub(super) velocity: Point,
    stride: f32,
    quiet: u16,
}

impl Motion {
    pub(super) fn stop(&mut self) {
        self.steering.pace = 0.;
        self.roaming = 0;
        self.speed = 0.;
        self.decision = 0;
    }

    pub(super) fn new() -> Self {
        // Give viewers a short stationary spawn before the first decision.
        Self {
            decision: 8,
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
        let half = self.radius();
        let blocks = |v: f32| (v - half).floor() as i32..=(v + half - 0.0001).floor() as i32;
        terrain.read_blocks(|get| {
            for bx in blocks(x) {
                for bz in blocks(z) {
                    // Fences and walls extend half a block above their own cell.
                    if y - y.floor() < 0.5
                        && super::collision::tall(get([bx, y.floor() as i32 - 1, bz]))
                    {
                        return false;
                    }
                    for by in y.floor() as i32..=(top - 0.0001).floor() as i32 {
                        if !super::collision::passable(get([bx, by, bz])) {
                            return false;
                        }
                    }
                }
            }
            true
        })
    }

    fn grass(&self, terrain: &Terrain) -> Option<(super::Pos, i32, i32)> {
        let [x, y, z] = self.block();
        let id = terrain.get([x, y, z]);
        if super::spawning::edible(id) {
            return Some(([x, y, z], id, AIR));
        }
        let below = [x, y - 1, z];
        (terrain.get(below) == GRASS_BLOCK).then_some((
            below,
            GRASS_BLOCK,
            crate::bedrock::world::DIRT,
        ))
    }

    fn decide(&mut self, players: &HashMap<uuid::Uuid, Slot>) {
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
                if d > 100. {
                    return None;
                }
                let held = p.inventory.hand().stack.item.vanilla_name();
                let bait = self.life.love == 0
                    && (self.species.likes(held)
                        || (self.species == Species::Pig && held == Some(super::riding::STICK)));
                if !bait && d > 64. {
                    return None;
                }
                Some((!bait, d.to_bits(), p.actor, a, b, c, p.eye_pose().position))
            })
            .min_by_key(|t| (t.0, t.1, t.2));
        if let Some((watch, _, _, a, b, c, eye)) = target {
            if !watch || (self.life.target.is_none() && self.motion.roaming == 0 && roll(4) == 0) {
                self.motion.roaming = 0;
                self.motion.steering.look = Some(eye);
                self.motion.steering.heading = Some((x - a).atan2(c - z).to_degrees());
                self.motion.speed = if !watch && (a - x).hypot(c - z) > 1.6 {
                    0.33 * self.species.movement()
                        * match self.species {
                            Species::Chicken => 1.,
                            Species::Pig => 1.2,
                            _ => 1.25,
                        }
                } else {
                    0.
                };
                self.motion.goal = (!watch).then_some([a, b, c]);
                self.motion.decision = if watch { 12 } else { 3 };
                return;
            }
        }
        self.motion.steering.look = None;
        if let Some([a, b, c]) = self.life.target {
            self.motion.roaming = 0;
            self.motion.speed = if (a - x).hypot(c - z) > 1.2 { 0.1 } else { 0. };
            self.motion.goal = Some([a, b, c]);
            self.motion.decision = 3;
            return;
        }
        // Keep a roaming direction across sensor checks, but notice food
        // or a parent without waiting for the whole walk to finish.
        if self.motion.roaming > 0 {
            self.motion.decision = 3;
            return;
        }
        if roll(3) == 0 {
            self.motion.speed = 0.;
        } else {
            self.motion.steering.heading = Some(self.yaw + roll(181) as f32 - 90.);
            // WalkController applies 0.33 of the species' roaming speed.
            self.motion.speed = 0.33 * self.species.movement();
        }
        self.motion.roaming = if self.motion.speed > 0. {
            40 + roll(61) as u8
        } else {
            12 + roll(29) as u8
        };
        self.motion.decision = 3;
    }

    pub(super) fn nearby(&self, players: &HashMap<uuid::Uuid, Slot>) -> bool {
        let [x, _, z] = self.position;
        players.values().any(|p| {
            p.active
                && (p.pose.position[0] - x).abs() <= 64.
                && (p.pose.position[2] - z).abs() <= 64.
        })
    }

    // Measure actual displacement after collisions, not the AI's desired speed.
    pub(super) fn record_motion(&mut self, game: &Game, before: Point) {
        self.motion.velocity = std::array::from_fn(|i| self.position[i] - before[i]);
        let [dx, _, dz] = self.motion.velocity;
        let swimming = self.motion.contact.kind == Some(crate::bedrock::fluids::Fluid::Water);
        if !swimming && (!self.motion.grounded || self.motion.contact.kind.is_some()) {
            return;
        }
        let distance = dx.hypot(dz);
        if !(0.001..=1.).contains(&distance) {
            return;
        }
        self.motion.stride += distance;
        let interval = if swimming { 1.5 } else { 1. };
        if self.motion.stride >= interval {
            self.motion.stride -= interval;
            if swimming {
                self.sound(game, "swim");
            } else {
                let [x, y, z] = self.block();
                let floor = game.terrain.get([x, y - 1, z]);
                game.emit(
                    self.position,
                    super::Kind::AnimalSound("step", self.species.name(), self.baby()),
                    floor,
                );
            }
        }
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

        if self.motion.contact.kind.is_some() {
            self.motion.descent = 0.;
        }
        self.motion.falling = self.vertical_speed();
        if self.motion.climbing {
            self.motion.falling = 0.16;
            self.motion.descent = 0.;
            self.motion.climbing = false;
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
                let damage = if self.motion.descent + y - landing > 3.
                    && self.contact(terrain).kind.is_some()
                {
                    0.
                } else {
                    (self.motion.descent + y - landing - 3.0001).ceil()
                };
                self.motion.descent = 0.;
                if damage > 0. && self.species != Species::Chicken {
                    self.sound(
                        game,
                        if damage > 4. {
                            "fall.big"
                        } else {
                            "fall.small"
                        },
                    );
                    self.damage(game, damage, 0);
                    if self.dying != 0 {
                        return;
                    }
                }
            }
            self.motion.falling = 0.;
        }

        let contact = self.contact(terrain);
        if self.motion.contact.kind.is_none()
            && contact.kind == Some(crate::bedrock::fluids::Fluid::Water)
            && self.motion.falling < -0.1
        {
            self.sound(game, "splash");
        }
        self.motion.contact = contact;
        if self.motion.contact.kind.is_some() {
            self.motion.descent = 0.;
        }
        self.drift(terrain);
        if self.recoil(terrain) {
            return;
        }
        self.motion.steering.walked = [0., 0.];
        if !self.species.hostile() {
            self.passive_goal(game, players);
        }
        let lava = self.motion.contact.kind == Some(crate::bedrock::fluids::Fluid::Lava);
        if lava
            || (self.motion.contact.kind.is_some()
                && (self.motion.goal.is_none() || self.motion.goal == self.motion.escape)
                && self.seat.drive.is_none()
                && !self.species.undead())
        {
            if self.motion.seek == 0 {
                self.motion.escape = self.shore(terrain);
                self.motion.seek = 15;
            } else {
                self.motion.seek -= 1;
            }
            if let Some(bank) = self.motion.escape {
                self.motion.goal = Some(bank);
                self.motion.speed = 0.16;
            }
        } else {
            self.motion.seek = 0;
            self.motion.escape = None;
        }
        self.walk(terrain);
    }

    fn passive_goal(&mut self, game: &Game, players: &HashMap<uuid::Uuid, Slot>) {
        let terrain = &game.terrain;
        let [x, _, z] = self.position;
        self.motion.roaming = self.motion.roaming.saturating_sub(1);
        if let Some((yaw, speed)) = self.seat.drive {
            self.motion.roaming = 0;
            let steering = &mut self.motion.steering;
            steering.heading = None;
            steering.look = None;
            steering.neck = 0.;
            steering.pitch = 0.;
            steering.pace = 0.;
            self.motion.goal = None;
            self.yaw = yaw;
            self.motion.speed = speed;
            self.motion.decision = 0;
        } else if let Some([a, b, c]) = self.life.target.filter(|_| self.holder.is_some()) {
            self.motion.roaming = 0;
            self.motion.steering.look = None;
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
            self.motion.steering.look = None;
            self.motion.roaming = 0;
            self.motion.panic = self.motion.panic.saturating_sub(1);
            self.motion.speed = match self.species {
                Species::Sheep => 0.16,
                Species::Cow => 0.14,
                Species::Pig | Species::Chicken => 0.12,
                _ => 0.,
            };
        } else if self.motion.grazing > 0 {
            self.motion.speed = 0.;
            self.motion.steering.pace = 0.;
            self.motion.grazing -= 1;
            if self.motion.grazing == 0 {
                if let Some((pos, from, _)) = self.grass(terrain).filter(|(p, id, new)| {
                    !game.settings.mob_griefing || terrain.change(*p, *id, *new)
                }) {
                    self.sound(game, "eat");
                    self.sheared = false;
                    self.grow(terrain, 1200);
                    if game.settings.mob_griefing {
                        game.emit(pos.map(|v| v as f32 + 0.5), super::Kind::Level(2001), from);
                    }
                }
            }
        } else if self.species == Species::Sheep
            && self.motion.grounded
            && self.life.love == 0
            && self.life.target.is_none()
            && self.motion.goal.is_none()
            && roll(if self.baby() { 50 } else { 1000 }) == 0
            && self.grass(terrain).is_some()
        {
            self.motion.steering.pace = 0.;
            self.motion.grazing = 36;
            self.motion.speed = 0.;
            self.motion.roaming = 0;
        } else if self.motion.decision == 0 {
            self.decide(players);
        } else {
            self.motion.decision -= 1;
        }
    }

    fn walk(&mut self, terrain: &Terrain) {
        let [x, y, z] = self.position;
        let mut heading = self.motion.steering.heading.unwrap_or(self.yaw);
        let mut limit = f32::INFINITY;
        if let Some(goal) = self.motion.goal {
            let [a, c] = self
                .motion
                .route
                .waypoint(self.position, goal)
                .unwrap_or([goal[0], goal[2]]);
            limit = (a - x).hypot(c - z);
            if limit > 0.001 {
                heading = (x - a).atan2(c - z).to_degrees();
            }
        } else {
            self.motion.route.reset();
        }
        let speed = if self.seat.drive.is_some() {
            self.yaw = heading;
            self.motion.speed.min(limit)
        } else {
            self.steer(heading, self.motion.speed, limit)
        };
        let speed = speed
            * match self.motion.contact.kind {
                Some(crate::bedrock::fluids::Fluid::Water) if self.species == Species::Drowned => {
                    0.9
                }
                Some(crate::bedrock::fluids::Fluid::Water) => 0.55,
                Some(crate::bedrock::fluids::Fluid::Lava) => 0.35,
                None => 1.,
            };
        if speed == 0. {
            return;
        }
        let (sin, cos) = heading.to_radians().sin_cos();
        let target = [x - speed * sin, self.position[1], z + speed * cos];
        if self.motion.contact.kind != Some(crate::bedrock::fluids::Fluid::Lava)
            && self.lava_ahead(terrain, target)
        {
            self.reroute(terrain);
            return;
        }
        if self.clear(terrain, target) {
            // Stop ordinary wandering at a drop higher than three blocks.
            if self.motion.grounded
                && self.seat.drive.is_none()
                && (1..=4).all(|dy| {
                    super::collision::empty(terrain.get([
                        target[0].floor() as i32,
                        target[1].floor() as i32 - dy,
                        target[2].floor() as i32,
                    ]))
                })
            {
                self.reroute(terrain);
                return;
            }
            self.motion.steering.walked = [target[0] - x, target[2] - z];
            self.position = target;
        } else if self.species.spider()
            && self.motion.goal.is_some()
            && self.clear(terrain, [x, y + 0.16, z])
        {
            self.motion.climbing = true;
        } else if self.motion.contact.kind.is_some() && !self.motion.grounded {
            let bank = y.floor() + 1.;
            if self.clear(terrain, [x, bank, z])
                && self.clear(terrain, [target[0], bank, target[2]])
            {
                self.motion.falling = 0.42;
                self.position[1] = (y + 0.24).min(bank);
            } else {
                self.reroute(terrain);
            }
        } else if self.motion.grounded
            && self.clear(terrain, [x, y + 1., z])
            && self.clear(terrain, [target[0], y + 1., target[2]])
        {
            self.motion.falling = 0.5;
            self.motion.grounded = false;
        } else if self.motion.grounded {
            self.reroute(terrain);
            if self.motion.goal.is_none() {
                self.motion.steering.heading = Some(self.yaw + 100. + roll(160) as f32);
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
        .map(|(&id, a)| (id, a.position, a.height(), a.radius()))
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
