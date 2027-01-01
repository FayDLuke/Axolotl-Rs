//! Liquid contact, swimming and air supply. Adapted from PowerNukkitX
//! EntityPhysical, FluctuateController and WalkController (POWERNUKKITX.md).
use super::{Animal, Game, Point, Species};
use crate::bedrock::{
    fluids::{self, Fluid},
    Terrain,
};

use super::collision::{empty, passable};

#[derive(Default, Clone, Copy)]
pub(super) struct Contact {
    pub kind: Option<Fluid>,
    surface: f32,
    pub(super) submerged: bool,
}

impl Contact {
    pub fn drag(self) -> f32 {
        match self.kind {
            Some(Fluid::Water) => 0.8,
            Some(Fluid::Lava) => 0.5,
            None => 1.,
        }
    }
}

impl Animal {
    pub(super) fn contact(&self, terrain: &Terrain) -> Contact {
        let [x, y, z] = self.position;
        let half = self.radius();
        let eye = y + self.height() * 0.85;
        let range = |v: f32| (v - half).floor() as i32..=(v + half - 0.0001).floor() as i32;
        let mut contact = Contact::default();
        terrain.read_blocks(|get| {
            for bx in range(x) {
                for bz in range(z) {
                    for by in y.floor() as i32..=(y + self.height() - 0.0001).floor() as i32 {
                        let id = get([bx, by, bz]);
                        let Some(kind) = fluids::liquid(id) else {
                            continue;
                        };
                        let surface = fluids::surface(by, id);
                        if surface <= y {
                            continue;
                        }
                        if kind == Fluid::Water
                            && bx == x.floor() as i32
                            && bz == z.floor() as i32
                            && by == eye.floor() as i32
                            && (eye < surface
                                || fluids::liquid(get([bx, by + 1, bz])) == Some(kind))
                        {
                            contact.submerged = true;
                        }
                        if contact.kind.is_none()
                            || (contact.kind == Some(kind) && surface > contact.surface)
                            || (kind == Fluid::Lava && contact.kind == Some(Fluid::Water))
                        {
                            contact.kind = Some(kind);
                            contact.surface = surface;
                        }
                    }
                }
            }
        });
        contact
    }

    pub(super) fn tick_contact(&mut self, game: &Game) {
        let wet = self.contact(&game.terrain);
        if wet.kind == Some(Fluid::Water)
            && self.motion.contact.kind.is_none()
            && self.motion.velocity[1] < -0.1
        {
            self.sound(game, "splash");
        }
        self.motion.contact = wet;
        if wet.kind.is_none() {
            let id = game.terrain.get(self.block());
            if let Some(name @ ("fire" | "soul_fire")) = super::spawning::block(id) {
                self.fire = 160;
                if self.cooldown == 0 {
                    self.damage(game, if name == "fire" { 1. } else { 2. }, 0);
                }
            }
        }
        if wet.submerged && !self.species.undead() {
            self.motion.underwater += 1;
            if self.motion.underwater >= 320 {
                self.motion.underwater = 300;
                if self.cooldown == 0 {
                    self.damage(game, 2., 0);
                }
            }
        } else {
            self.motion.underwater = 0;
        }
        match wet.kind {
            Some(Fluid::Water) => self.fire = 0,
            Some(Fluid::Lava) => {
                self.fire = 300;
                self.motion.grazing = 0;
                if self.cooldown == 0 {
                    self.damage(game, 4., 0);
                }
            }
            None => {}
        }
    }

    pub(super) fn vertical_speed(&self) -> f32 {
        let wet = self.motion.contact;
        let vy = self.motion.falling;
        let Some(kind) = wet.kind else {
            return (vy - 0.08).max(if self.species == Species::Chicken {
                -0.08
            } else {
                -0.9
            });
        };
        // Undead walk on the bottom. Drowned can pursue a swimmer vertically.
        if kind == Fluid::Water && self.species.undead() {
            if self.species == Species::Drowned {
                if let Some(target) = self.motion.goal {
                    return (vy * 0.6 + (target[1] - self.position[1]).clamp(-1., 1.) * 0.05)
                        .clamp(-0.12, 0.12);
                }
            }
            return (vy * 0.8 - 0.02).max(-0.1);
        }
        // Accelerate toward a species-sized draft. Keep the feet under the
        // surface and damp vertical velocity instead of snapping to block tops.
        let draft = (self.height() * 0.52).min(0.7);
        let error = wet.surface - draft - self.position[1];
        (vy * 0.6 + error * 0.14).clamp(-0.16, 0.14)
    }

    // Walking into exposed lava is unsafe even before the feet sink below
    // its surface. Physical knockback can still throw an animal into it.
    pub(super) fn lava_ahead(&self, terrain: &Terrain, [x, y, z]: Point) -> bool {
        let r = self.radius() - 0.0001;
        terrain.read_blocks(|at| {
            [x - r, x + r].into_iter().any(|a| {
                [z - r, z + r].into_iter().any(|c| {
                    let column = |b| at([a.floor() as i32, b, c.floor() as i32]);
                    let h = y.floor() as i32;
                    for by in (h - 3..=h).rev() {
                        let id = column(by);
                        if !empty(id) {
                            return fluids::liquid(id) == Some(Fluid::Lava);
                        }
                    }
                    false
                })
            })
        })
    }

    // BlockLiquid.getFlowVector: the depth field grows toward the
    // downstream cell. The horizontal component is zero in still water.
    pub(super) fn drift(&mut self, terrain: &Terrain) {
        let Some(kind) = self.motion.contact.kind else {
            return;
        };
        let [x, y, z] = self.block();
        let mut flow = [0f32; 2];
        terrain.read_blocks(|at| {
            let depth = |id| f32::from(fluids::depth(id) & 7);
            let id = at([x, y, z]);
            if fluids::liquid(id) != Some(kind) {
                return;
            }
            for [dx, dz] in [[-1, 0], [1, 0], [0, -1], [0, 1]] {
                let other = at([x + dx, y, z + dz]);
                let difference = if fluids::liquid(other) == Some(kind) {
                    depth(other) - depth(id)
                } else if empty(other) {
                    let below = at([x + dx, y - 1, z + dz]);
                    if fluids::liquid(below) != Some(kind) {
                        continue;
                    }
                    8. + depth(below) - depth(id)
                } else {
                    continue;
                };
                flow[0] += dx as f32 * difference;
                flow[1] += dz as f32 * difference;
            }
        });
        let length = flow[0].hypot(flow[1]);
        if length == 0. {
            return;
        }
        let speed = if kind == Fluid::Water { 0.028 } else { 0.008 };
        let mut next = self.position;
        next[0] += flow[0] * speed / length;
        next[2] += flow[1] * speed / length;
        if self.clear(terrain, next) {
            self.position = next;
        }
    }

    pub(super) fn shore(&self, terrain: &Terrain) -> Option<Point> {
        let [x, y, z] = self.block();

        for radius in 1i32..=6 {
            for dx in -radius..=radius {
                let dz = radius - dx.abs();
                for z in [z - dz, z + dz] {
                    for h in (y - 1..=y + 1).rev() {
                        let floor = terrain.get([x + dx, h, z]);
                        if passable(floor) || super::collision::tall(floor) {
                            continue;
                        }
                        let p = [(x + dx) as f32 + 0.5, (h + 1) as f32, z as f32 + 0.5];
                        if empty(terrain.get([x + dx, h + 1, z])) && self.clear(terrain, p) {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }
}
