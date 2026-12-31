//! Passive mobs. Species data and interactions adapted from PowerNukkitX
//! EntityCow, EntitySheep and EntityPig (LGPL-3.0, see rust/POWERNUKKITX.md).
mod ai;
mod interaction;
pub(super) use interaction::Prompt;
mod life;
mod navigation;
mod network;
mod riding;
pub(super) use riding::{RIDER_OFFSET, SEAT};
mod spawning;
mod storage;
#[cfg(test)]
mod tests;
pub(super) use network::Visible;

use super::{
    inventory::{Change, Item, Stack},
    teleport::coordinate,
    world_event::Kind,
    Game, GameMode, Pos, Session, Slot,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{atomic::Ordering, Arc, Mutex},
};

const LIMIT: usize = 64;
const USAGE: &str = "Usage: /summon <cow|sheep|pig> [x y z]";
type Point = [f32; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Species {
    Cow,
    Sheep,
    Pig,
}

impl Species {
    fn name(self) -> &'static str {
        match self {
            Self::Cow => "minecraft:cow",
            Self::Sheep => "minecraft:sheep",
            Self::Pig => "minecraft:pig",
        }
    }
    fn health(self) -> f32 {
        if self == Self::Sheep {
            8.
        } else {
            10.
        }
    }
    fn height(self) -> f32 {
        if self == Self::Pig {
            0.9
        } else {
            1.3
        }
    }
    fn likes(self, held: Option<&str>) -> bool {
        match self {
            Self::Cow | Self::Sheep => held == Some("minecraft:wheat"),
            Self::Pig => matches!(
                held,
                Some("minecraft:carrot" | "minecraft:potato" | "minecraft:beetroot")
            ),
        }
    }
}

fn roll(bound: u32) -> u32 {
    getrandom::u32().unwrap_or_default() % bound
}

const COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

fn dye(item: Option<&str>) -> Option<u8> {
    let color = item?.strip_prefix("minecraft:")?.strip_suffix("_dye")?;
    COLORS.iter().position(|&c| c == color).map(|i| i as u8)
}

struct Animal {
    life: life::Life,
    saddled: bool,
    holder: Option<u32>,
    return_lead: bool,
    seat: riding::Seat,
    species: Species,
    position: Point,
    yaw: f32,
    health: f32,
    color: u8,
    sheared: bool,
    cooldown: u8,
    dying: u8,
    fire: u16,
    hit_by_player: u8,
    motion: ai::Motion,
}

impl Animal {
    fn new(species: Species, position: Point) -> Self {
        let color = if species == Species::Sheep {
            match roll(100_000) {
                0..164 => 6,
                164..15_000 => [15, 15, 7, 8][roll(4) as usize],
                _ => 0,
            }
        } else {
            0
        };
        Self {
            life: Default::default(),
            saddled: false,
            holder: None,
            return_lead: false,
            seat: Default::default(),
            species,
            position,
            yaw: 0.,
            health: species.health(),
            color,
            sheared: false,
            cooldown: 0,
            dying: 0,
            fire: 0,
            hit_by_player: 0,
            motion: ai::Motion::new(),
        }
    }

    fn block(&self) -> Pos {
        self.position.map(|n| n.floor() as i32)
    }

    fn sound(&self, game: &Game, name: &'static str) {
        game.emit(
            self.position,
            Kind::AnimalSound(name, self.species.name(), self.baby()),
            -1,
        );
    }

    fn wool(&self, count: u8) -> Stack {
        let name = format!("{}_wool", COLORS[self.color as usize]);
        Stack::loose(Item::by_name(&name).expect("registered wool"), count)
    }

    fn loot(&self, cooked: bool, looting: u8) -> Vec<Stack> {
        if self.baby() {
            return vec![];
        }
        let (name, max) = match (self.species, cooked) {
            (Species::Cow, false) => ("beef", 3),
            (Species::Cow, true) => ("cooked_beef", 3),
            (Species::Sheep, false) => ("mutton", 2),
            (Species::Sheep, true) => ("cooked_mutton", 2),
            (Species::Pig, false) => ("porkchop", 3),
            (Species::Pig, true) => ("cooked_porkchop", 3),
        };
        let mut loot = vec![Stack::loose(
            Item::by_name(name).expect("registered meat"),
            1 + roll(max) as u8 + roll(1 + u32::from(looting)) as u8,
        )];
        if self.species == Species::Cow {
            let leather = roll(3) as u8 + roll(1 + u32::from(looting)) as u8;
            if leather != 0 {
                loot.push(Stack::loose(Item::by_name("leather").unwrap(), leather));
            }
        } else if self.species == Species::Sheep && !self.sheared {
            loot.push(self.wool(1));
        }
        if self.saddled {
            loot.push(Stack::loose(Item::by_name("saddle").unwrap(), 1));
        }
        loot
    }

    fn reachable(&self, game: &Game, player: &Slot) -> bool {
        let mut target = self.position;
        target[1] += self.height() * 0.5;
        let eye = player.eye_pose();
        let from = eye.position;
        let delta: Point = std::array::from_fn(|i| target[i] - from[i]);
        let distance = delta[0].hypot(delta[2]).hypot(delta[1]);
        let [pitch, yaw, _] = eye.rotation.map(f32::to_radians);
        let dot =
            pitch.cos() * (delta[2] * yaw.cos() - delta[0] * yaw.sin()) - delta[1] * pitch.sin();
        if distance > 6. || dot < -0.5 {
            return false;
        }
        let steps = (distance * 8.).ceil() as i32;
        (1..steps).all(|n| {
            let pos = std::array::from_fn(|i| {
                (from[i] + delta[i] * n as f32 / steps as f32).floor() as i32
            });
            game.terrain.get(pos) == super::world::AIR
        })
    }

    fn damage(&mut self, game: &Game, damage: f32, looting: u8) -> bool {
        if damage <= 0. || self.dying > 0 {
            return false;
        }
        if damage >= self.health {
            let mut drops = self.loot(self.fire > 0, looting);
            if self.return_lead {
                drops.push(Stack::loose(Item::by_name("lead").unwrap(), 1));
            }
            let xp = if !self.baby() && self.hit_by_player > 0 {
                1 + roll(3) as i32
            } else {
                0
            };
            if !game.animal_drops(self.position, &drops, xp) {
                return false;
            }
            self.holder = None;
            self.return_lead = false;
            self.health = 0.;
            self.dying = 20;
            self.sound(game, "death");
        } else {
            self.life.love = 0;
            self.health -= damage;
            self.cooldown = 10;
            self.sound(game, "hurt");
        }
        true
    }

    fn hit(&mut self, game: &Game, player: &mut Slot, damage: f32) {
        player.swings = player.swings.wrapping_add(1);
        if self.cooldown > 0 || damage <= 0. {
            return;
        }
        let weapon = player.inventory.hand().stack.item;
        let previous = (self.fire, self.hit_by_player);
        self.hit_by_player = 100;
        self.fire = self.fire.max(80 * u16::from(weapon.level("fire_aspect")));
        if !self.damage(game, damage, weapon.level("looting")) {
            (self.fire, self.hit_by_player) = previous;
            return;
        }
        if self.dying == 0 {
            self.flee(player.pose.feet(), weapon.level("knockback"));
        }
        if player.finite() {
            player.vitals.exhaust(0.1);
            player.wear_tool(game, true);
        }
    }
}

// Keep the same lock order as combat and block placement: players, animals,
// then drops or terrain. Network snapshots never acquire the player lock.
#[derive(Default)]
pub(super) struct Animals {
    actors: Mutex<BTreeMap<u32, Animal>>,
    path: Mutex<Option<std::path::PathBuf>>,
    spawn_ticks: std::sync::atomic::AtomicU32,
}

impl Animals {
    pub(super) fn occupies(&self, [x, y, z]: Pos, block: i32) -> bool {
        let top = y as f32 + if navigation::tall(block) { 1.5 } else { 1. };
        self.actors.lock().unwrap().values().any(|a| {
            let [px, py, pz] = a.position;
            a.dying == 0
                && (px - x as f32 - 0.5).abs() < 0.5 + 0.45 * a.scale()
                && (pz - z as f32 - 0.5).abs() < 0.5 + 0.45 * a.scale()
                && py < top
                && py + a.height() > y as f32
        })
    }
}

impl Game {
    pub(super) fn summon(&self, sender: Option<&str>, args: &str) -> Result<String, &'static str> {
        let mut parts = args.split_whitespace();
        let name = parts.next().ok_or(USAGE)?.to_ascii_lowercase();
        let species = match name.strip_prefix("minecraft:").unwrap_or(&name) {
            "cow" => Species::Cow,
            "sheep" => Species::Sheep,
            "pig" => Species::Pig,
            _ => return Err(USAGE),
        };
        let origin = if let Some(name) = sender {
            self.players
                .lock()
                .unwrap()
                .values()
                .find(|p| p.active && !p.dead && p.player.name.eq_ignore_ascii_case(name))
                .ok_or("Player not found")?
                .pose
                .feet()
        } else {
            let spawn = self.terrain.environment.lock().unwrap().spawn;
            self.terrain.safe_spawn(spawn).feet()
        };
        let mut position = origin;
        if let Some(x) = parts.next() {
            for (i, arg) in [x, parts.next().ok_or(USAGE)?, parts.next().ok_or(USAGE)?]
                .into_iter()
                .enumerate()
            {
                position[i] = coordinate(arg, origin[i], -30_000_000., 30_000_000.)?;
            }
        }
        if parts.next().is_some() {
            return Err(USAGE);
        }
        self.spawn_animal(species, position)
    }

    pub(super) fn spawn_egg(&self, name: &str, [x, y, z]: Pos) -> bool {
        let species = match name {
            "cow_spawn_egg" => Species::Cow,
            "pig_spawn_egg" => Species::Pig,
            "sheep_spawn_egg" => Species::Sheep,
            _ => return false,
        };
        self.spawn_animal(species, [x as f32 + 0.5, y as f32, z as f32 + 0.5])
            .is_ok()
    }

    fn spawn_animal(&self, species: Species, position: Point) -> Result<String, &'static str> {
        let animal = Animal::new(species, position);
        let mut animals = self.animals.actors.lock().unwrap();
        if !animal.clear(&self.terrain, position) {
            return Err("Blocked or invalid spawn position");
        }
        if animals.len() >= LIMIT {
            return Err("Animal limit reached");
        }
        let id = self.next_actor.fetch_add(1, Ordering::Relaxed);
        if id > i32::MAX as u32 {
            return Err("Actor range exhausted");
        }
        animals.insert(id, animal);
        let [x, y, z] = position;
        Ok(format!(
            "Summoned {} #{id} at {x:.2}, {y:.2}, {z:.2}",
            species.name()
        ))
    }

    pub(super) fn blast_animals(&self, damage: impl Fn(Point, f32) -> f32) {
        for a in self.animals.actors.lock().unwrap().values_mut() {
            let amount = damage(a.position, a.height());
            if amount > 0. {
                a.damage(self, amount, 0);
            }
        }
    }

    pub(super) fn tick_animals(&self, players: &mut HashMap<uuid::Uuid, Slot>) {
        let mut animals = self.animals.actors.lock().unwrap();
        self.spawn_herd(&mut animals, players);
        if animals.is_empty() {
            return;
        }
        for a in animals.values_mut() {
            a.motion.active = a.nearby(players);
            if a.dying == 0 && a.motion.active {
                a.age(&self.terrain);
                a.hit_by_player = a.hit_by_player.saturating_sub(1);
                if a.fire > 0 {
                    if a.fire % 20 == 1 && a.cooldown == 0 {
                        a.damage(self, 1., 0);
                    }
                    a.fire -= 1;
                }
            }
        }
        life::pair(self, &mut animals);
        animals.retain(|&id, animal| {
            animal.drive(id, players);
            if animal.dying > 0 {
                animal.dying -= 1;
                return animal.dying > 0;
            }
            animal.cooldown = animal.cooldown.saturating_sub(1);
            animal.follow_lead(self, players);
            animal.step(self, players);
            animal.carry(players);
            animal.position[1] >= -64.
        });
        ai::separate(&mut animals, &self.terrain);
    }
}

impl Session<'_> {
    pub(super) fn use_animal(&mut self, actor: u32, slot: i32, item: i16) {
        if self.edits >= 32
            || self.awaiting_move
            || !(self.animals.contains(actor) || self.actors.contains(actor))
        {
            return;
        }
        self.edits += 1;
        let mut players = self.game.players.lock().unwrap();
        let player = players
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap();
        let hand = player.inventory.hand();
        if player.dead
            || player.mode == GameMode::Spectator
            || player.teleport_id != self.sent_teleport
            || slot != i32::from(hand.slot)
            || item != hand.stack.item.id
        {
            return;
        }
        if self.actors.contains(actor) {
            self.game.boat_action(actor, player, false);
        } else {
            self.animal_action(actor, player, None);
        }
    }

    pub(super) fn animal_action(&self, actor: u32, player: &mut Slot, attack: Option<f32>) {
        let mut animals = self.game.animals.actors.lock().unwrap();
        let Some(animal) = animals.get_mut(&actor) else {
            return;
        };
        if animal.dying != 0
            || !self.view.contains(animal.block())
            || !animal.reachable(self.game, player)
        {
            return;
        }
        match attack {
            Some(amount) => animal.hit(self.game, player, amount),
            None => animal.interact(self.game, player, actor),
        }
    }
}
