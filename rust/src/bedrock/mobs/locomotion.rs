//! Mob steering and hit motion. Based on PowerNukkitX WalkController,
//! LookController, EntityLiving and EntityPhysical (see POWERNUKKITX.md).
use super::{Animal, Point};
use crate::bedrock::Terrain;

#[derive(Default)]
pub(super) struct Steering {
    pub heading: Option<f32>,
    pub look: Option<Point>,
    pub pitch: f32,
    pub neck: f32,
    pub pace: f32,
    pub walked: [f32; 2],
    recoil: [f32; 2],
    // A session may sample the same tick more than once. Send each hit once.
    pub hit_id: u32,
    pub hit_velocity: Point,
}

fn delta(from: f32, to: f32) -> f32 {
    (to - from + 180.).rem_euclid(360.) - 180.
}

impl Animal {
    // Body follows the route. The head can track the player around a corner.
    pub(super) fn steer(&mut self, heading: f32, speed: f32, limit: f32) -> f32 {
        let eye = self.position[1] + self.height() * 0.85;
        let s = &mut self.motion.steering;
        let old_head = self.yaw + s.neck;
        self.yaw = (self.yaw + delta(self.yaw, heading).clamp(-30., 30.)).rem_euclid(360.);
        let [x, _, z] = self.position;
        let (look, pitch) = match s.look {
            Some([a, b, c]) => {
                let horizontal = (a - x).hypot(c - z);
                let look = if horizontal < 0.001 {
                    self.yaw
                } else {
                    (x - a).atan2(c - z).to_degrees()
                };
                let pitch = (eye - b).atan2(horizontal).to_degrees();
                (look, pitch.clamp(-45., 45.))
            }
            None => (heading, 0.),
        };
        let head = old_head + delta(old_head, look).clamp(-40., 40.);
        s.neck = delta(self.yaw, head).clamp(-60., 60.);
        s.pitch += (pitch - s.pitch).clamp(-10., 10.);
        // Ease in/out over several ticks. Do not coast past a waypoint or
        // shorten the path through a solid inside corner.
        s.pace += (speed - s.pace) * 0.43;
        if s.pace < 0.002 {
            s.pace = 0.;
        }
        let alignment = if self.holder.is_some() {
            1.
        } else {
            delta(self.yaw, heading).to_radians().cos().max(0.)
        };
        (s.pace * alignment).min(limit)
    }

    pub(super) fn knock_back(&mut self, [dx, dz]: [f32; 2], force: f32) {
        let length = dx.hypot(dz);
        if length < 1e-6 {
            return;
        }
        let m = &mut self.motion;
        m.grazing = 0;
        m.panic = 40;
        m.route.reset();
        m.goal = None;
        m.decision = 0;
        m.speed = 0.;
        let s = &mut m.steering;
        s.look = None;
        s.heading = Some((-dx).atan2(dz).to_degrees());
        s.pace = 0.;
        let [vx, vz] = s.walked;
        s.recoil = [
            vx * 0.5 + dx / length * force,
            vz * 0.5 + dz / length * force,
        ];
        m.falling = (m.falling * 0.5 + force).min(0.4);
        s.hit_id = s.hit_id.wrapping_add(1);
        s.hit_velocity = [s.recoil[0], m.falling, s.recoil[1]];
    }

    // Apply the world-space impulse independently of steering, including
    // while leashed. Sweep each axis so strong hits can slide along walls
    // without skipping a fence or a one-block obstacle.
    pub(super) fn recoil(&mut self, terrain: &Terrain) -> bool {
        let mut velocity = self
            .motion
            .steering
            .recoil
            .map(|v| v * self.motion.contact.drag());
        if velocity == [0., 0.] {
            return false;
        }
        let start = self.position;
        let steps = (velocity[0].abs().max(velocity[1].abs()) * 8.).ceil() as u32;
        for _ in 0..steps {
            for (axis, v) in [0, 2].into_iter().zip(&mut velocity) {
                if *v == 0. {
                    continue;
                }
                let mut next = self.position;
                next[axis] += *v / steps as f32;
                if self.clear(terrain, next) {
                    self.position = next;
                } else {
                    *v = 0.;
                }
            }
        }
        // PNX default friction: 0.95 in air, times 0.4^0.55749 on ground.
        let drag = if self.motion.grounded { 0.57 } else { 0.95 };
        let s = &mut self.motion.steering;
        s.walked = [self.position[0] - start[0], self.position[2] - start[2]];
        s.recoil = velocity.map(|v| v * drag);
        if s.recoil[0].hypot(s.recoil[1]) < 0.08 {
            s.recoil = [0., 0.];
        }
        let heading = s.heading.unwrap_or(self.yaw);
        self.steer(heading, 0., 0.);
        true
    }
}
