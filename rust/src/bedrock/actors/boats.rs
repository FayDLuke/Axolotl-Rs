//! ItemBoat and EntityBoat. Only the first seat steers. Never accept
//! predicted vehicle positions, velocity, or ownership from the client.
use super::*;

const WOODS: [&str; 11] = [
    "oak_boat",
    "spruce_boat",
    "birch_boat",
    "jungle_boat",
    "acacia_boat",
    "dark_oak_boat",
    "mangrove_boat",
    "bamboo_raft",
    "cherry_boat",
    "pale_oak_boat",
    "poplar_boat",
];
pub(super) fn variant(name: &str) -> Option<u8> {
    if name == "boat" {
        return Some(0);
    }
    WOODS.iter().position(|&s| s == name).map(|i| i as u8)
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Boat {
    pub variant: u8,
    #[serde(skip)]
    pub riders: Vec<(Uuid, u32)>,
    #[serde(skip)]
    pub paddles: [f32; 2],
    #[serde(skip)]
    velocity: Point,
    #[serde(skip)]
    submerged: u8,
}

fn water(world: &Terrain, pos: Point) -> Option<f32> {
    let [x, y, z] = cell(pos);
    for h in [y + 1, y, y - 1] {
        let id = world.get([x, h, z]);
        if fluids::liquid(id) == Some(Fluid::Water) {
            return Some(fluids::surface(h, id));
        }
    }
    None
}
fn clear(world: &Terrain, [x, y, z]: Point, occupied: bool) -> bool {
    if x.abs() > 30_000_000. || z.abs() > 30_000_000. || y >= 320. {
        return false;
    }
    world.read_blocks(|at| {
        for dx in [-0.64, 0., 0.64] {
            for dz in [-0.64, 0., 0.64] {
                for dy in [0.01, 0.49] {
                    let id = at(cell([x + dx, y + dy, z + dz]));
                    if id != AIR && fluids::liquid(id).is_none() {
                        return false;
                    }
                }
            }
        }
        !occupied
            || [0.7, 1.5].iter().all(|dy| {
                let id = at(cell([x, y + dy, z]));
                id == AIR || fluids::liquid(id).is_some()
            })
    })
}
impl Game {
    pub(super) fn place_boat(&self, p: &Slot, target: Pos, variant: u8) -> bool {
        let [x, y, z] = target;
        let mut position = [x as f32 + 0.5, y as f32, z as f32 + 0.5];
        if let Some(level) = water(&self.terrain, position) {
            position[1] = (level - 0.25).max(y as f32 - 0.5);
        }
        if !clear(&self.terrain, position, false) {
            return false;
        }
        let mut pool = self.actors.pool.lock().unwrap();
        if pool.len() >= LIMIT
            || pool.values().any(|a| {
                matches!(a.kind, Body::Boat(_))
                    && (0..3).all(|i| (a.position[i] - position[i]).abs() < 1.3)
            })
        {
            return false;
        }
        pool.insert(
            self.next_actor.fetch_add(1, Ordering::Relaxed),
            Actor {
                position,
                yaw: p.pose.rotation[1],
                kind: Body::Boat(Boat {
                    variant,
                    ..Default::default()
                }),
            },
        );
        self.emit(position, Kind::Sound("splash"), -1);
        true
    }

    pub(in crate::bedrock) fn boat_prompt(&self, id: u32, p: &Slot) -> bool {
        self.actors
            .pool
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|a| a.can_board(p, &self.terrain))
    }

    pub(in crate::bedrock) fn boat_action(&self, id: u32, p: &mut Slot, attack: bool) {
        let mut pool = self.actors.pool.lock().unwrap();
        let Some(a) = pool.get_mut(&id) else { return };
        if !a.reachable(p, &self.terrain) {
            return;
        }
        let board = a.can_board(p, &self.terrain);
        let Body::Boat(b) = &mut a.kind else { return };
        if attack {
            if p.movement.vehicle == Some(id) {
                return;
            }
            let Some(item) = Item::by_name(WOODS[b.variant as usize]) else {
                return;
            };
            if p.finite() && !self.animal_drops(a.position, &[Stack::loose(item, 1)], 0) {
                return;
            }
            pool.remove(&id);
        } else if board {
            p.movement.vehicle = Some(id);
            p.movement.boat_input = Default::default();
            p.eating = None;
            p.cancel_mining();
            b.carry(p, b.riders.len(), a.position, a.yaw);
            b.riders.push((p.player.uuid, p.actor));
        }
    }
}

impl Actor {
    fn reachable(&self, p: &Slot, world: &Terrain) -> bool {
        let eye = p.eye_pose();
        if p.dead || p.mode == GameMode::Spectator || !eye.reaches(cell(self.position), 6.) {
            return false;
        }
        (1..24).all(|i| {
            let t = i as f32 / 24.;
            let q = std::array::from_fn(|j| eye.position[j] * (1. - t) + self.position[j] * t);
            let id = world.get(cell(q));
            id == AIR || fluids::liquid(id).is_some()
        })
    }
    fn can_board(&self, p: &Slot, world: &Terrain) -> bool {
        matches!(&self.kind, Body::Boat(b) if b.riders.len()<2 && !b.riders.contains(&(p.player.uuid,p.actor)))
            && p.movement.vehicle.is_none()
            && !p.movement.sneak_pressed
            && self.reachable(p, world)
            && clear(world, self.position, true)
    }
}

impl Boat {
    pub(super) fn valid(&self) -> bool {
        (self.variant as usize) < WOODS.len()
    }
    fn carry(&self, p: &mut Slot, seat: usize, [x, y, z]: Point, yaw: f32) {
        let back = seat as f32 * 0.6;
        let raft = self.variant == 7;
        p.movement.boat_seat = Some((seat as u8, raft));
        p.pose.position = [
            x + back * yaw.to_radians().sin(),
            y + EYE_HEIGHT + if raft { 0.47 } else { 0.17 },
            z - back * yaw.to_radians().cos(),
        ];
        p.fall_distance = 0.;
    }
    pub(super) fn tick(
        &mut self,
        id: u32,
        pos: &mut Point,
        yaw: &mut f32,
        players: &mut Players,
        game: &Game,
    ) -> bool {
        let world = &game.terrain;
        self.riders.retain(|(uuid, actor)| {
            players.get(uuid).is_some_and(|p| {
                p.actor == *actor
                    && p.active
                    && !p.dead
                    && p.mode != GameMode::Spectator
                    && p.movement.vehicle == Some(id)
            })
        });
        let input = self
            .riders
            .first()
            .and_then(|(u, _)| players.get_mut(u))
            .map(|p| {
                let (x, z, ticks) = &mut p.movement.boat_input;
                if *ticks == 0 {
                    return (0., 0.);
                }
                *ticks -= 1;
                (*x, *z)
            })
            .unwrap_or_default();
        let (turn, forward) = input;
        *yaw = (*yaw - 4. * turn).rem_euclid(360.);
        let surface = water(world, *pos);
        let wet = surface.is_some_and(|h| pos[1] < h);
        let drag = if wet { 0.9 } else { 0.52 };
        let thrust = if forward < 0. { 0.012 } else { 0.04 };
        self.velocity[0] = self.velocity[0] * drag - yaw.to_radians().sin() * forward * thrust;
        self.velocity[2] = self.velocity[2] * drag + yaw.to_radians().cos() * forward * thrust;
        self.velocity[1] = if let Some(h) = surface.filter(|_| wet) {
            (h - 0.25 - pos[1]).clamp(-0.08, 0.12)
        } else {
            (self.velocity[1] - 0.04).max(-0.5)
        };
        for (i, time) in self.paddles.iter_mut().enumerate() {
            let rowing = forward.abs() > 0.01 || (i == 0 && turn < 0.) || (i == 1 && turn > 0.);
            *time = if rowing { *time + 0.04 } else { 0. };
        }
        for axis in [1, 0, 2] {
            let mut next = *pos;
            next[axis] += self.velocity[axis];
            if clear(world, next, !self.riders.is_empty()) {
                *pos = next;
            } else {
                self.velocity[axis] = 0.;
            }
        }
        self.submerged = if surface.is_some_and(|h| h > pos[1] + 0.55) {
            self.submerged.saturating_add(1)
        } else {
            0
        };
        if self.submerged >= 60 || pos[1] < -64. {
            self.riders.clear();
        }
        for (seat, (u, _)) in self.riders.iter().enumerate() {
            self.carry(players.get_mut(u).unwrap(), seat, *pos, *yaw);
        }
        pos[1] >= -64.
    }
}
