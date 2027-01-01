//! Server tick lifetimes and exclusive pairing. Inspired by PowerNukkitX
//! AnimalGrowExecutor, LoveTimeoutExecutor and BreedingExecutor.
use super::{roll, Animal, BTreeMap, Game, Ordering, Point, LIMIT};
use crate::bedrock::Terrain;

pub(super) const GROW: u16 = 20 * 1200;
pub(super) const REST: u16 = 20 * 60;
pub(super) const LOVE: u16 = 20 * 30;
const COURT: u16 = 200;

#[derive(Default)]
pub(super) struct Life {
    pub growth: u16,
    pub rest: u16,
    pub love: u16,
    pub feeds: u8,
    mate: Option<u32>,
    court: u16,
    pub target: Option<Point>,
}

impl Animal {
    pub(super) fn baby(&self) -> bool {
        self.life.growth != 0 || self.traits.juvenile
    }

    pub(super) fn scale(&self) -> f32 {
        if self.baby() {
            0.5
        } else {
            1.
        }
    }

    pub(super) fn height(&self) -> f32 {
        if self.traits.juvenile {
            0.98
        } else {
            self.species.height() * self.scale()
        }
    }

    pub(super) fn feed(&mut self, terrain: &Terrain) -> bool {
        if self.traits.paused {
            return false;
        }
        if self.baby() {
            self.grow(terrain, self.life.growth.div_ceil(10));
            self.life.feeds = self.life.feeds.wrapping_add(1);
        } else if self.life.love == 0 && self.life.rest == 0 {
            self.life.love = LOVE;
        } else {
            return false;
        }
        self.motion.grazing = 0;
        true
    }

    pub(super) fn grow(&mut self, terrain: &Terrain, ticks: u16) {
        if self.life.growth > 0 && !self.traits.paused {
            self.life.growth = self.life.growth.saturating_sub(ticks);
            // Wait for room rather than growing into a wall or low ceiling.
            if !self.baby() && !self.clear(terrain, self.position) {
                self.life.growth = 1;
            }
        }
    }

    pub(super) fn age(&mut self, terrain: &Terrain) {
        self.life.rest = self.life.rest.saturating_sub(1);
        self.life.love = self.life.love.saturating_sub(1);
        self.grow(terrain, 1);
    }
}

// Symmetric wool metadata combinations from BreedableComponent.buildDyeCombos.
pub(super) fn inherited(a: u8, b: u8) -> u8 {
    match (a.min(b), a.max(b)) {
        (0, 14) => 6,
        (0, 13) => 5,
        (0, 11) => 3,
        (0, 15) => 7,
        (0, 7) => 8,
        (4, 14) => 1,
        (11, 14) => 10,
        (4, 11) => 13,
        (11, 13) => 9,
        (6, 10) => 2,
        _ if roll(2) == 0 => a,
        _ => b,
    }
}

fn distance(a: Point, b: Point) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

// Work from a stable snapshot so neither update order nor the number of
// viewers changes the speed of courtship or the number of offspring.
pub(super) fn pair(game: &Game, animals: &mut BTreeMap<u32, Animal>) {
    let mut adults = Vec::new();
    let mut young = Vec::new();
    for (&id, a) in animals.iter_mut() {
        a.life.target = None;
        if a.dying != 0 || !a.motion.active || a.species.hostile() {
            continue;
        }
        if a.baby() {
            young.push(id);
        } else {
            adults.push((id, a.species, a.position, a.life.love > 0));
        }
    }
    for id in young {
        let a = animals.get_mut(&id).unwrap();
        a.life.target = adults
            .iter()
            .filter(|(_, kind, _, _)| *kind == a.species)
            .map(|(_, _, pos, _)| (distance(*pos, a.position), *pos))
            .filter(|(d, _)| *d <= 16. * 16.)
            .min_by_key(|(d, _)| d.to_bits())
            .filter(|(d, _)| *d > 4.)
            .map(|(_, p)| p);
    }
    for &(id, kind, pos, loves) in &adults {
        if !loves || animals[&id].life.love == 0 || animals[&id].life.target.is_some() {
            continue;
        }
        let previous = animals[&id].life.mate;
        let mate = adults
            .iter()
            .copied()
            .filter(|&(other, species, p, ready)| {
                other != id
                    && ready
                    && species == kind
                    && animals[&other].life.target.is_none()
                    && animals[&other].life.love > 0
                    && distance(pos, p) <= 16. * 16.
            })
            .min_by_key(|&(other, _, p, _)| (Some(other) != previous, distance(pos, p).to_bits()));
        let Some((other, _, dest, _)) = mate else {
            let a = animals.get_mut(&id).unwrap();
            a.life.mate = None;
            a.life.court = 0;
            continue;
        };
        let ticks = if previous == Some(other) && animals[&other].life.mate == Some(id) {
            animals[&id].life.court.saturating_add(1)
        } else {
            1
        };
        for (parent, partner, target) in [(id, other, dest), (other, id, pos)] {
            let a = animals.get_mut(&parent).unwrap();
            a.life.mate = Some(partner);
            a.life.target = Some(target);
            a.life.court = ticks;
        }
        if ticks < COURT || distance(pos, dest) > 4. || animals.len() >= LIMIT {
            continue;
        }
        // Even at close range, a solid partition must prevent breeding.
        if (1..8).any(|step| {
            let t = step as f32 / 8.;
            let between = std::array::from_fn(|axis| pos[axis] + t * (dest[axis] - pos[axis]));
            !animals[&id].clear(&game.terrain, between)
        }) {
            continue;
        }
        let mut child = Animal::new(kind, pos);
        child.life.growth = GROW;
        child.traits.climate = animals[&if roll(2) == 0 { id } else { other }]
            .traits
            .climate;
        child.color = inherited(animals[&id].color, animals[&other].color);
        if !child.clear(&game.terrain, pos) {
            continue;
        }
        let actor = game.next_actor.fetch_add(1, Ordering::Relaxed);
        if actor > i32::MAX as u32 || !game.animal_drops(pos, &[], 1 + roll(7) as i32) {
            continue;
        }
        for parent in [id, other] {
            animals.get_mut(&parent).unwrap().life = Life {
                rest: REST,
                ..Life::default()
            };
        }
        animals.insert(actor, child);
    }
}
