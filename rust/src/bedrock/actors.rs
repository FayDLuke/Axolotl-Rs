//! Non-living Bedrock actors. The game tick holds players before this pool.
//! Network viewers read snapshots only. Actor IDs and riders are session-local.
mod boats;
mod explosions;
mod network;
mod projectiles;
pub(super) use network::Visible;
pub(super) use projectiles::Missile;

use super::{
    fluids::{self, Fluid},
    inventory::{Item, Stack},
    wire::Packet,
    world::{AIR, EYE_HEIGHT},
    world_event::Kind,
    Game, GameMode, Pos, Slot, Terrain,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
};
use uuid::Uuid;
type Point = [f32; 3];
type Players = HashMap<Uuid, Slot>;
const LIMIT: usize = 128;
// Includes equipment tags, block states and filled shulkers in 27-slot boats.
const MAX_ACTOR_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Actors {
    pool: Mutex<BTreeMap<u32, Actor>>,
    path: Option<PathBuf>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Actor {
    position: Point,
    yaw: f32,
    kind: Body,
}
#[derive(Serialize, Deserialize)]
enum Body {
    Boat(boats::Boat),
    Tnt(explosions::Tnt),
    #[serde(skip)]
    Shot(projectiles::Shot),
}
fn cell(pos: Point) -> Pos {
    pos.map(|x| x.floor() as i32)
}

impl Actors {
    pub(super) fn attach(&mut self, dir: &Path, next: &AtomicU32) -> Result<()> {
        let path = dir.join("axolotl-vehicles-tnt.json");
        if path.try_exists()? || path.is_symlink() {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_file() && meta.len() <= MAX_ACTOR_BYTES,
                "invalid actor file"
            );
            let actors: Vec<Actor> = serde_json::from_slice(&std::fs::read(&path)?)?;
            ensure!(actors.len() <= LIMIT, "too many actors");
            for actor in actors {
                let [x, y, z] = actor.position;
                ensure!(
                    x.abs() <= 30_000_001.
                        && z.abs() <= 30_000_001.
                        && (-64.0..321.).contains(&y)
                        && actor.yaw.is_finite(),
                    "invalid actor position"
                );
                match &actor.kind {
                    Body::Boat(b) => ensure!(b.valid(), "invalid boat"),
                    Body::Shot(_) => anyhow::bail!("unexpected saved shot"),
                    Body::Tnt(t) => ensure!(t.valid(), "invalid TNT"),
                }
                self.pool
                    .get_mut()
                    .unwrap()
                    .insert(next.fetch_add(1, Ordering::Relaxed), actor);
            }
        }
        self.path = Some(path);
        Ok(())
    }

    pub(super) fn save(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let pool = self.pool.lock().unwrap();
        if pool.is_empty() && !path.try_exists()? {
            return Ok(());
        }
        let bytes = serde_json::to_vec(
            &pool
                .values()
                .filter(|a| !matches!(a.kind, Body::Shot(_)))
                .collect::<Vec<_>>(),
        )?;
        ensure!(
            bytes.len() as u64 <= MAX_ACTOR_BYTES,
            "actor file too large"
        );
        super::atomic_write(path, &bytes, path.try_exists()?)
    }
}

impl Game {
    pub(super) fn prime_automatic(&self, pos: Pos, old: i32) {
        // Automated sources have no player for a plugin to authorize.
        if !self.listeners.is_empty() {
            return;
        }
        let mut pool = self.actors.pool.lock().unwrap();
        if pool.len() < LIMIT && explosions::is_tnt(old) && self.terrain.change(pos, old, AIR) {
            explosions::prime(self, &mut pool, pos, 80, 0);
        }
    }
    pub(super) fn tick_actors(&self, players: &mut Players) {
        let mut pool = self.actors.pool.lock().unwrap();
        let mut blasts = Vec::new();
        let mut ignitions = Vec::new();
        pool.retain(|&id, a| match &mut a.kind {
            Body::Shot(s) => s.tick(self, players, &mut a.position, &mut ignitions),
            Body::Boat(b) => b.tick(id, &mut a.position, &mut a.yaw, players, self),
            Body::Tnt(t) => {
                if t.tick(&mut a.position, &self.terrain) && blasts.len() < 4 {
                    blasts.push((a.position, t.owner));
                    false
                } else {
                    a.position[1] >= -64.
                }
            }
        });
        // Each impact frees one slot. Only the first shot at a given
        // block can replace it with a primed actor.
        for (pos, id, owner) in ignitions {
            if self.terrain.change(pos, id, AIR) {
                explosions::prime(self, &mut pool, pos, 80, owner);
            }
        }
        for p in players.values_mut() {
            if p.movement.boat_seat.is_none() {
                continue;
            }
            let vehicle = p.movement.vehicle.and_then(|id| pool.get(&id));
            let seated = vehicle.is_some_and(|a| match &a.kind {
                Body::Boat(b) => b.riders.contains(&(p.player.uuid, p.actor)),
                _ => false,
            });
            if !seated {
                p.movement.boat_seat = None;
                p.movement.vehicle = None;
            }
        }
        for (pos, owner) in blasts {
            explosions::explode(self, pos, owner, players, &mut pool);
        }
    }
}

impl Slot {
    pub(super) fn use_actor_item(&mut self, game: &Game, pos: Pos, target: Pos, face: u8) -> bool {
        let held = self.inventory.hand().stack.item;
        let name = held.identifier().unwrap_or("");
        let old = game.terrain.get(pos);
        if let Some(variant) = boats::variant(name) {
            if face == 1 && old != AIR && game.place_boat(self, target, variant) {
                self.cancel_mining();
                if self.finite() {
                    Arc::make_mut(&mut self.inventory).consume_held();
                    self.inventory_dirty = true;
                }
            }
            return true;
        }
        if (matches!(name, "flint_and_steel" | "fire_charge") || held.level("fire_aspect") > 0)
            && explosions::is_tnt(old)
        {
            let mut pool = game.actors.pool.lock().unwrap();
            if pool.len() < LIMIT
                && game.allow_block(self, pos, old, false)
                && game.terrain.change(pos, old, AIR)
            {
                explosions::prime(game, &mut pool, pos, 80, self.player.uuid.as_u128());
                self.cancel_mining();
                if self.finite() {
                    if name == "fire_charge" {
                        Arc::make_mut(&mut self.inventory).consume_held();
                        self.inventory_dirty = true;
                    } else {
                        self.wear_tool(game, false);
                    }
                }
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests;
