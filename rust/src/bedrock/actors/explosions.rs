//! PowerNukkitX BlockTnt, EntityTnt and Explosion. BedrockData already
//! expresses blast resistance in the units used by the ray marcher.
use super::*;
use crate::bedrock::{vitals::Cause, world::BEDROCK};
use std::{collections::BTreeMap, io::Read, sync::LazyLock};

static TNT: LazyLock<i32> = LazyLock::new(|| Item::by_name("tnt").unwrap().block as i32);
static RESISTANCE: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let mut bytes = Vec::new();
    flate2::read::ZlibDecoder::new(&include_bytes!("../../../protocol/2259/resistance.zlib")[..])
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
});
pub(super) fn is_tnt(id: i32) -> bool {
    id == *TNT
}
#[derive(Serialize, Deserialize)]
pub(super) struct Tnt {
    pub fuse: u8,
    pub owner: u128,
    velocity: Point,
}
impl Tnt {
    pub(super) fn valid(&self) -> bool {
        self.fuse <= 80 && self.velocity.iter().all(|f| f.abs() <= 1.)
    }
    pub(super) fn tick(&mut self, pos: &mut Point, world: &Terrain) -> bool {
        self.fuse = self.fuse.saturating_sub(1);
        self.velocity[1] = (self.velocity[1] - 0.04).max(-0.9);
        for axis in [1, 0, 2] {
            let mut next = *pos;
            next[axis] += self.velocity[axis];
            let mut edge = next;
            edge[axis] += self.velocity[axis].signum() * 0.49;
            let id = world.get(cell(edge));
            if id == AIR || fluids::liquid(id).is_some() {
                *pos = next;
                self.velocity[axis] *= 0.98;
            } else if axis == 1 {
                self.velocity[1] *= -0.5;
                self.velocity[0] *= 0.7;
                self.velocity[2] *= 0.7;
            } else {
                self.velocity[axis] = 0.;
            }
        }
        self.fuse == 0
    }
}
pub(super) fn prime(game: &Game, pool: &mut BTreeMap<u32, Actor>, p: Pos, fuse: u8, owner: u128) {
    let position = p.map(|v| v as f32 + 0.5);
    let angle = (getrandom::u32().unwrap_or(0) % 360) as f32;
    let velocity = [
        0.02 * angle.to_radians().cos(),
        0.2,
        0.02 * angle.to_radians().sin(),
    ];
    pool.insert(
        game.next_actor.fetch_add(1, Ordering::Relaxed),
        Actor {
            position,
            yaw: 0.,
            kind: Body::Tnt(Tnt {
                fuse,
                owner,
                velocity,
            }),
        },
    );
    game.emit(position, Kind::Sound("fuse"), -1);
}

fn affected(world: &Terrain, origin: Point, power: f32) -> BTreeMap<Pos, i32> {
    let mut hit = BTreeMap::new();
    let mut random = [0u8; 1352];
    let _ = getrandom::fill(&mut random);
    let mut samples = random.into_iter();
    world.read_blocks(|at| {
        // Surface of a 16-cube, 1,352 independent rays.
        for x in 0..16 {
            for y in 0..16 {
                for z in 0..16 {
                    if ![x, y, z].iter().any(|&n| n == 0 || n == 15) {
                        continue;
                    }
                    let vector = [x, y, z].map(|n| n as f32 - 7.5);
                    let length = vector[0].hypot(vector[1]).hypot(vector[2]);
                    let step = vector.map(|n| n * 0.3 / length);
                    let mut force = power * (0.7 + 0.6 * f32::from(samples.next().unwrap()) / 255.);
                    let mut p = origin;
                    while force > 0. {
                        let pos = cell(p);
                        let id = at(pos);
                        if id != AIR {
                            let resistance = RESISTANCE
                                .get(id as usize)
                                .copied()
                                .unwrap_or(f32::INFINITY);
                            force -= (resistance + 0.3) * 0.3;
                            if force > 0. && id != BEDROCK && fluids::liquid(id).is_none() {
                                hit.insert(pos, id);
                            }
                        }
                        force -= 0.225;
                        for i in 0..3 {
                            p[i] += step[i];
                        }
                    }
                }
            }
        }
    });
    hit
}

fn impact(world: &Terrain, origin: Point, feet: Point, height: f32, radius: f32) -> f32 {
    let delta: Point = std::array::from_fn(|i| feet[i] - origin[i]);
    let distance = delta[0].hypot(delta[1]).hypot(delta[2]);
    if distance >= radius {
        return 0.;
    }
    // Sample feet, torso and head against terrain before removing blocks.
    let visible = world.read_blocks(|at| {
        (0..3)
            .filter(|&i| {
                let mut ray = delta;
                ray[1] += height * (i as f32 + 0.5) / 3.;
                (1..32).all(|j| {
                    let id = at(cell(std::array::from_fn(|k| {
                        origin[k] + ray[k] * j as f32 / 32.
                    })));
                    id == AIR || fluids::liquid(id).is_some()
                })
            })
            .count()
    });
    (1. - distance / radius) * visible as f32 / 3.
}

fn damage(i: f32, power: f32) -> f32 {
    (i * i + i) * (7. * power) + 1.
}

pub(super) fn explode(
    game: &Game,
    origin: Point,
    owner: u128,
    players: &mut Players,
    pool: &mut BTreeMap<u32, Actor>,
) {
    blast(game, origin, Some(owner), players, pool);
}

impl Game {
    pub(in crate::bedrock) fn creeper_blast(&self, origin: Point, players: &mut Players) {
        blast(
            self,
            origin,
            None,
            players,
            &mut self.actors.pool.lock().unwrap(),
        );
    }
}

fn blast(
    game: &Game,
    origin: Point,
    tnt_owner: Option<u128>,
    players: &mut Players,
    pool: &mut BTreeMap<u32, Actor>,
) {
    let power = if tnt_owner.is_some() { 4. } else { 3. };
    game.emit(origin, Kind::Sound("explode"), -1);
    game.emit(origin, Kind::Level(2025), 2);
    let difficulty = game.terrain.environment.lock().unwrap().difficulty;
    let owner = tnt_owner.unwrap_or(0);
    let uuid = Uuid::from_u128(owner);
    for p in players.values_mut() {
        if !p.active
            || p.dead
            || !p.finite()
            || (tnt_owner.is_some() && p.player.uuid != uuid && !game.settings.pvp)
        {
            continue;
        }
        let feet = p.pose.feet();
        let i = impact(&game.terrain, origin, feet, p.movement.height(), 2. * power);
        if i <= 0. {
            continue;
        }
        let amount = damage(i, power);
        let dealt = match difficulty {
            0 => 0.,
            1 => (amount / 2. + 1.).min(amount),
            3 => amount * 1.5,
            _ => amount,
        };
        if p.hurt(dealt, Cause::Explosion) {
            let mut delta: Point = std::array::from_fn(|k| feet[k] - origin[k]);
            delta[1] += 0.9;
            let length = delta[0].hypot(delta[1]).hypot(delta[2]).max(0.01);
            let mut packet = Packet::new(0x28);
            packet.uint(p.actor);
            for d in delta {
                packet.float(d * i / length);
            }
            packet.uint(0);
            let _ = p.inbox.lock().unwrap().deliver(packet, false);
        }
    }
    game.blast_animals(|feet, height| {
        let i = impact(&game.terrain, origin, feet, height, 2. * power);
        if i > 0. {
            damage(i, power)
        } else {
            0.
        }
    });
    if tnt_owner.is_none() && (!game.settings.mob_griefing || !game.listeners.is_empty()) {
        return;
    }
    // Without the initiating player a plugin cannot evaluate its block veto.
    let allowed = |pos, id| {
        game.listeners.is_empty()
            || players
                .get(&uuid)
                .is_some_and(|p| game.allow_block(p, pos, id, false))
    };
    for (pos, id) in affected(&game.terrain, origin, power) {
        if game.terrain.get(pos) != id || !allowed(pos, id) {
            continue;
        }
        if is_tnt(id) {
            if pool.len() < LIMIT && game.terrain.change(pos, id, AIR) {
                prime(
                    game,
                    pool,
                    pos,
                    10 + (getrandom::u32().unwrap_or(0) % 20) as u8,
                    owner,
                );
            }
            continue;
        }
        if game
            .terrain
            .dependent(pos, id)
            .is_some_and(|(p, b)| !allowed(p, b))
        {
            continue;
        }
        let drops = crate::bedrock::mining::blast_drops(id);
        game.harvest(pos, id, &drops, 0);
    }
}
