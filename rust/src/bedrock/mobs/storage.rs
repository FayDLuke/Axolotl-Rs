//! Axolotl-owned world sidecar. Runtime IDs and transient AI targets are
//! session-local. Never restore riders, stale IDs, or actors mid-death.
use super::{life, Animal, Animals, Species, LIMIT};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Herd {
    version: u8,
    animals: Vec<Saved>,
    #[serde(default)]
    spawners: Vec<super::spawner::Spawner>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    species: Species,
    #[serde(default)]
    traits: super::behavior::Traits,
    position: super::Point,
    yaw: f32,
    health: f32,
    color: u8,
    sheared: bool,
    saddled: bool,
    growth: u16,
    rest: u16,
    love: u16,
    fire: u16,
    #[serde(default)]
    trident: bool,
    #[serde(default)]
    lay_in: u16,
}

impl From<&Animal> for Saved {
    fn from(a: &Animal) -> Self {
        Self {
            species: a.species,
            traits: a.traits,
            position: a.position,
            yaw: a.yaw,
            health: a.health,
            color: a.color,
            sheared: a.sheared,
            saddled: a.saddled,
            growth: a.life.growth,
            rest: a.life.rest,
            love: a.life.love,
            fire: a.fire,
            trident: a.trident,
            lay_in: a.lay_in,
        }
    }
}

impl Saved {
    fn restore(self) -> Result<Animal> {
        let [x, y, z] = self.position;
        ensure!(
            x.abs() <= 30_000_000.
                && z.abs() <= 30_000_000.
                && (-64.0..320.0).contains(&y)
                && self.yaw.is_finite(),
            "invalid animal position"
        );
        ensure!(
            self.traits.valid(self.species, self.growth)
                && self.health > 0.
                && self.health <= self.species.health()
                && self.color < 16
                && (self.species == Species::Sheep || (self.color == 0 && !self.sheared))
                && (!self.saddled || self.species == Species::Pig)
                && (!self.trident || (self.species.zombie() && !self.traits.rod))
                && self.fire <= 300
                && self.growth <= life::GROW
                && self.rest <= life::REST
                && self.love <= life::LOVE
                && (self.growth == 0
                    || (!self.sheared && !self.saddled && self.rest == 0 && self.love == 0))
                && (self.love == 0 || self.rest == 0),
            "invalid animal state"
        );
        let mut a = Animal::new(self.species, self.position);
        a.traits = self.traits;
        a.fuse = u8::from(a.traits.ignited);
        a.yaw = self.yaw;
        a.health = self.health;
        a.color = self.color;
        a.sheared = self.sheared;
        a.saddled = self.saddled;
        a.life.growth = self.growth;
        a.life.rest = self.rest;
        a.life.love = self.love;
        a.fire = self.fire;
        a.trident = self.trident;
        if self.lay_in > 0 {
            a.lay_in = self.lay_in.min(12000);
        }
        Ok(a)
    }
}

impl Animals {
    pub(in crate::bedrock) fn attach(&mut self, dir: &Path, next: &AtomicU32) -> Result<()> {
        let path = dir.join("axolotl-animals.json");
        if path.try_exists()? || path.is_symlink() {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_file() && meta.len() <= 131072,
                "invalid animal file"
            );
            let herd: Herd = serde_json::from_slice(&fs::read(&path)?)
                .context("reading axolotl-animals.json")?;
            ensure!(
                herd.version == 1 && herd.animals.len() <= LIMIT,
                "unsupported animal data"
            );
            ensure!(
                herd.spawners.len() <= super::spawner::MAX,
                "too many spawners"
            );
            let spawners = self.spawners.get_mut().unwrap();
            for s in herd.spawners {
                let [x, y, z] = s.pos;
                ensure!(
                    x.unsigned_abs() <= 30_000_000
                        && z.unsigned_abs() <= 30_000_000
                        && (-64..320).contains(&y)
                        && s.delay <= 800,
                    "invalid spawner"
                );
                ensure!(spawners.insert(s.pos, s).is_none(), "duplicate spawner");
            }
            let animals = herd
                .animals
                .into_iter()
                .map(Saved::restore)
                .collect::<Result<Vec<_>>>()?;
            let pool = self.actors.get_mut().unwrap();
            for a in animals {
                pool.insert(next.fetch_add(1, Ordering::Relaxed), a);
            }
        }
        *self.path.get_mut().unwrap() = Some(path);
        Ok(())
    }

    pub(in crate::bedrock) fn save(&self) -> Result<()> {
        let store = self.path.lock().unwrap();
        let Some(path) = store.as_ref() else {
            return Ok(());
        };
        let animals: Vec<_> = self
            .actors
            .lock()
            .unwrap()
            .values()
            .filter(|a| a.dying == 0)
            .map(Saved::from)
            .collect();
        let spawners: Vec<_> = self.spawners.lock().unwrap().values().copied().collect();
        if animals.is_empty() && spawners.is_empty() && !path.try_exists()? {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&Herd {
            version: 1,
            animals,
            spawners,
        })?;
        crate::bedrock::atomic_write(path, &bytes, path.try_exists()?)
    }
}
