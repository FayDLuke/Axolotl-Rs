//! ItemBoat and EntityBoat. Only the first seat steers. Never accept
//! predicted vehicle positions, velocity, or ownership from the client.
use super::*;
use crate::bedrock::inventory::containers::{Container, Contents};
use crate::bedrock::inventory::SavedStack;
const DRAFT: f32 = 0.25;
const HALF_WIDTH: f32 = 0.64;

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
const CHEST_WOODS: [&str; 11] = [
    "oak_chest_boat",
    "spruce_chest_boat",
    "birch_chest_boat",
    "jungle_chest_boat",
    "acacia_chest_boat",
    "dark_oak_chest_boat",
    "mangrove_chest_boat",
    "bamboo_chest_raft",
    "cherry_chest_boat",
    "pale_oak_chest_boat",
    "poplar_chest_boat",
];
pub(super) fn variant(name: &str) -> Option<(u8, bool)> {
    let name = match name {
        "boat" => "oak_boat",
        "chest_boat" => "oak_chest_boat",
        other => other,
    };
    for (chest, woods) in [(false, &WOODS), (true, &CHEST_WOODS)] {
        if let Some(i) = woods.iter().position(|&n| n == name) {
            return Some((i as u8, chest));
        }
    }
    None
}

// Missing cargo denotes a legacy, two-seat boat. An empty list denotes a
// one-seat chest boat. Recover typed NBT from the same catalog as block storage.
mod cargo {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        value: &Option<Arc<Contents>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let items = value
            .as_ref()
            .unwrap()
            .save()
            .map_err(serde::ser::Error::custom)?;
        items.serialize(s)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Arc<Contents>>, D::Error> {
        let saved = Vec::<SavedStack<serde_json::Value>>::deserialize(d)?;
        saved
            .into_iter()
            .map(SavedStack::into_nbt)
            .collect::<Result<_>>()
            .and_then(|v| Contents::load(v, Container::Chest))
            .map(Some)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Boat {
    pub variant: u8,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "cargo")]
    pub cargo: Option<Arc<Contents>>,
    #[serde(skip)]
    pub riders: Vec<(Uuid, u32)>,
    #[serde(skip)]
    pub paddles: [f32; 2],
    #[serde(skip)]
    velocity: Point,
    #[serde(skip)]
    submerged: u8,
}

// Use the highest surface touching the hull, including at chunk boundaries.
// Looking only under the pilot loses buoyancy over gaps and flowing water.
fn water(world: &Terrain, [x, y, z]: Point) -> Option<f32> {
    world.read_blocks(|at| {
        let mut highest: Option<f32> = None;
        for i in (x - HALF_WIDTH).floor() as i32..=(x + HALF_WIDTH).floor() as i32 {
            for k in (z - HALF_WIDTH).floor() as i32..=(z + HALF_WIDTH).floor() as i32 {
                for h in ((y - 0.5).floor() as i32..=(y + 0.5).floor() as i32).rev() {
                    let id = at([i, h, k]);
                    if fluids::liquid(id) == Some(Fluid::Water) {
                        let level = fluids::surface(h, id);
                        highest = Some(highest.map_or(level, |v| v.max(level)));
                        break;
                    }
                }
            }
        }
        highest
    })
}
fn clear(world: &Terrain, [x, y, z]: Point, occupied: bool) -> bool {
    if x.abs() > 30_000_000. || z.abs() > 30_000_000. || y >= 320. {
        return false;
    }
    world.read_blocks(|at| {
        for dx in [-HALF_WIDTH, 0., HALF_WIDTH] {
            for dz in [-HALF_WIDTH, 0., HALF_WIDTH] {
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
    pub(super) fn place_boat(&self, p: &Slot, target: Pos, (variant, chest): (u8, bool)) -> bool {
        let [x, y, z] = target;
        let mut position = [x as f32 + 0.5, y as f32, z as f32 + 0.5];
        if let Some(level) = water(&self.terrain, position) {
            position[1] = (level - DRAFT).max(y as f32 - 0.5);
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
                    cargo: chest.then(Arc::default),
                    ..Default::default()
                }),
            },
        );
        self.emit(position, Kind::Sound("splash"), -1);
        true
    }

    pub(in crate::bedrock) fn boat_prompt(&self, id: u32, p: &Slot) -> &'static str {
        let pool = self.actors.pool.lock().unwrap();
        let Some(a) = pool.get(&id) else { return "" };
        if p.movement.sneak_pressed && a.cargo(p, &self.terrain).is_some() {
            "action.interact.opencontainer"
        } else if a.can_board(p, &self.terrain) {
            "action.interact.ride.boat"
        } else {
            ""
        }
    }

    pub(in crate::bedrock) fn boat_contents(&self, id: u32, p: &Slot) -> Option<Arc<Contents>> {
        self.actors
            .pool
            .lock()
            .unwrap()
            .get(&id)?
            .cargo(p, &self.terrain)
    }
    // Validation and publishing run under the same players lock that guards
    // actor ticks, damage, removals and other viewers' stack requests.
    pub(in crate::bedrock) fn publish_cargo(&self, id: u32, next: Arc<Contents>) {
        let mut pool = self.actors.pool.lock().unwrap();
        if let Some(Actor {
            kind: Body::Boat(b),
            ..
        }) = pool.get_mut(&id)
        {
            if b.cargo.is_some() {
                b.cargo = Some(next);
            }
        }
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
            let woods = if b.cargo.is_some() {
                &CHEST_WOODS
            } else {
                &WOODS
            };
            let Some(item) = Item::by_name(woods[b.variant as usize]) else {
                return;
            };
            let mut items = Vec::new();
            if p.finite() {
                items.push(Stack::loose(item, 1));
            }
            if let Some(cargo) = &b.cargo {
                items.extend(cargo.loot());
            }
            // Do not destroy the vehicle if the entire drop cannot fit.
            if !items.is_empty() && !self.animal_drops(a.position, &items, 0) {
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
    fn cargo(&self, p: &Slot, world: &Terrain) -> Option<Arc<Contents>> {
        let Body::Boat(b) = &self.kind else {
            return None;
        };
        let items = b.cargo.as_ref()?;
        self.reachable(p, world).then(|| items.clone())
    }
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
        let Body::Boat(boat) = &self.kind else {
            return false;
        };
        let seats = if boat.cargo.is_some() { 1 } else { 2 };
        boat.riders.len() < seats
            && !boat.riders.contains(&(p.player.uuid, p.actor))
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
            (h - DRAFT - pos[1]).clamp(-0.08, 0.12)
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
