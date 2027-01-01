//! ItemEntity simulation. Advance once per server tick, independent of viewer count.
mod merge;
use super::{
    inventory::{containers::Container, Item, Request, Stack},
    wire::Packet,
    world::{View, AIR, EYE_HEIGHT},
    Game, Pose, Session, Terrain,
};
use crate::config::GameMode;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{atomic::Ordering, Arc, Mutex},
};

const MAX_DROPS: usize = 512;
#[derive(Default)]
pub(super) struct Drops(Mutex<BTreeMap<u32, Entity>>);
#[derive(Default)]
pub(super) struct Visible(HashMap<u32, ([f32; 3], u8)>);

impl Drops {
    pub fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}
enum Payload {
    Item(Stack),
    Orb { value: i32, target: Option<u32> },
}
struct Entity {
    payload: Payload,
    position: [f32; 3],
    velocity: [f32; 3],
    grounded: bool,
    delay: u16,
    lifetime: u16,
    taken: Option<u32>,
}
impl Entity {
    fn new(stack: Stack, position: [f32; 3], velocity: [f32; 3], delay: u16) -> Self {
        Self {
            payload: Payload::Item(stack),
            position,
            velocity,
            grounded: false,
            delay,
            lifetime: 6000,
            taken: None,
        }
    }
    fn orb(value: i32, position: [f32; 3]) -> Self {
        let bits = getrandom::u64().unwrap_or(0x800080008000);
        let scale = |n: u16| f32::from(n) / 65535.0 * 0.4;
        let velocity = [
            scale(bits as u16) - 0.2,
            scale((bits >> 16) as u16),
            scale((bits >> 32) as u16) - 0.2,
        ];
        Self {
            payload: Payload::Orb {
                value,
                target: None,
            },
            position,
            velocity,
            grounded: false,
            delay: 21,
            lifetime: 6000,
            taken: None,
        }
    }

    fn orb_tick(&mut self, game: &Game, players: &mut HashMap<uuid::Uuid, super::Slot>) -> bool {
        let Payload::Orb { value, target } = &mut self.payload else {
            unreachable!()
        };
        let [a, b, c] = self.position;
        let nearest = players
            .values_mut()
            .filter(|s| s.active && !s.dead && s.mode != GameMode::Spectator)
            .filter_map(|s| {
                let [x, y, z] = s.pose.position;
                let d = (x - a).powi(2) + (y - EYE_HEIGHT - b).powi(2) + (z - c).powi(2);
                (d <= 64. && (Some(s.actor) == *target || self.delay == 0)).then_some((s, d))
            })
            .min_by_key(|(s, d)| (Some(s.actor) != *target, d.to_bits(), s.actor));
        if self.delay == 0 {
            self.delay = 21;
        }
        let Some((s, _)) = nearest else {
            *target = None;
            return true;
        };
        *target = Some(s.actor);
        let [x, y, z] = s.pose.position;
        let delta = [
            x - a,
            y - EYE_HEIGHT + s.movement.eye_height() * 0.5 - b,
            z - c,
        ];
        let distance = delta.iter().map(|f| f * f).sum::<f32>().sqrt();
        if distance > 0.0 && distance < 8.0 {
            for (v, d) in self.velocity.iter_mut().zip(delta) {
                *v += d / distance * 0.2 * (1. - distance / 8.).powi(2);
            }
        }
        if s.xp_cooldown == 0
            && (x - a).abs() < 0.425
            && (z - c).abs() < 0.425
            && (-0.25..s.movement.height()).contains(&(b - (y - EYE_HEIGHT)))
        {
            s.pickup_xp(game, *value);
            return false;
        }
        true
    }

    fn count(&self) -> u8 {
        match &self.payload {
            Payload::Item(stack) => stack.count,
            Payload::Orb { .. } => 1,
        }
    }

    fn thrown(stack: Stack, pose: Pose) -> Self {
        let mut position = pose.position;
        position[1] += 1.3 - EYE_HEIGHT;
        let [pitch, yaw, _] = pose.rotation.map(f32::to_radians);
        Self::new(
            stack,
            position,
            [
                -pitch.cos() * yaw.sin() * 0.4,
                -pitch.sin() * 0.4,
                pitch.cos() * yaw.cos() * 0.4,
            ],
            40,
        )
    }
    fn step(&mut self, terrain: &Terrain) {
        self.velocity[1] = (self.velocity[1] - 0.04).max(-1.0);
        self.grounded = false;
        for axis in [1, 0, 2] {
            let v = self.velocity[axis];
            if v == 0.0 {
                continue;
            }
            let mut next = self.position;
            next[axis] += v;
            let block = next.map(|n| n.floor() as i32);
            if terrain.get(block) == AIR {
                self.position = next;
                self.velocity[axis] *= 0.98;
            } else {
                if axis == 1 && v < 0.0 {
                    self.position[1] = (block[1] + 1) as f32;
                    self.grounded = true;
                }
                self.velocity[axis] = 0.0;
            }
            if axis != 1 && self.grounded {
                self.velocity[axis] *= 0.6;
                if self.velocity[axis].abs() < 0.001 {
                    self.velocity[axis] = 0.0
                }
            }
        }
    }
    fn nearby(&self, pose: Pose, height: f32) -> bool {
        let [x, y, z] = pose.position;
        let [a, b, c] = self.position;
        (x - a).abs() <= 1.425
            && (z - c).abs() <= 1.425
            && (-0.75..=height + 0.5).contains(&(b - (y - EYE_HEIGHT)))
    }
    fn spawn(&self, actor: u32) -> Packet {
        if let Payload::Orb { value, .. } = &self.payload {
            let mut p = Packet::new(0x0d);
            p.int(actor as i32);
            p.uint(actor);
            p.string("minecraft:xp_orb");
            for f in self.position.into_iter().chain(self.velocity) {
                p.float(f);
            }
            p.raw(&[0; 17]); // four rotations and an empty attribute list
            p.raw(&[1, 15, 2, 2]); // EXPERIENCE_VALUE, IntMetadataProperty
            p.int(*value);
            p.raw(&[0; 4]); // property lists, links, no passenger
            return p;
        }
        let Payload::Item(stack) = &self.payload else {
            unreachable!()
        };
        let mut p = Packet::new(0x0f);
        p.int(actor as i32);
        p.uint(actor);
        stack.write(&mut p);
        for f in self.position.into_iter().chain(self.velocity) {
            p.float(f)
        }
        p.raw(&[0, 0]); // no extra metadata, not fishing
        p
    }
    fn movement(&self, actor: u32) -> Packet {
        let mut p = Packet::new(0x12);
        p.uint(actor);
        p.raw(&[self.grounded as u8]);
        for f in self.position {
            p.float(f)
        }
        p.raw(&[0; 3]);
        p
    }
}

impl Game {
    pub(super) fn drop_inventory(&self, slot: &mut super::Slot) -> Result<(), &'static str> {
        // Hold the players lock before the drops lock, like ordinary stack
        // transactions. Do not clear an inventory if all drops cannot fit.
        let mut inventory = (*slot.inventory).clone();
        let items = inventory.take_on_death();
        if matches!(slot.mode, GameMode::Survival | GameMode::Adventure) {
            let mut drops = self.drops.0.lock().unwrap();
            let orbs = slot.xp.death_orbs();
            if drops.len() + items.len() + orbs.len() > MAX_DROPS {
                return Err("Item entity limit reached");
            }
            let mut pos = slot.pose.position;
            pos[1] -= EYE_HEIGHT;
            for value in orbs {
                let id = self.next_actor.fetch_add(1, Ordering::Relaxed);
                drops.insert(id, Entity::orb(value, pos));
            }
            for stack in items {
                let actor = self.next_actor.fetch_add(1, Ordering::Relaxed);
                let offset = getrandom::u32().unwrap_or(0x80008000);
                let motion = |v: u16| f32::from(v) / 65535.0 * 0.2 - 0.1;
                let velocity = [motion(offset as u16), 0.2, motion((offset >> 16) as u16)];
                drops.insert(actor, Entity::new(stack, pos, velocity, 10));
            }
        }
        slot.inventory = Arc::new(inventory);
        Ok(())
    }

    pub(super) fn harvest(&self, pos: super::Pos, original: i32, items: &[Stack], xp: i32) -> bool {
        let center = pos.map(|n| n as f32 + 0.5);
        if Container::at(original) == Some(Container::Shulker) {
            let contents = self.terrain.container(pos);
            if !contents.empty() {
                // A filled box always drops once, even in Creative. Do not
                // remove it until there is room for the entire drop.
                let Some((item, _)) = Item::by_block(original) else {
                    return false;
                };
                let mut packed = Stack::loose(item, 1);
                packed.packed = Some(contents.clone());
                return self.spawn_loot(center, &[packed], 0, || {
                    self.terrain.move_shulker(pos, original, &contents, false)
                });
            }
        }
        let xp = if matches!(
            Container::machine(original),
            Some(Container::Furnace | Container::Smoker | Container::Blast)
        ) {
            xp + self.terrain.container(pos).1.reward()
        } else {
            xp
        };
        self.spawn_loot(center, items, xp, || {
            self.terrain.remove_block(pos, original)
        })
    }

    pub(super) fn animal_drops(&self, pos: [f32; 3], items: &[Stack], xp: i32) -> bool {
        self.spawn_loot(pos, items, xp, || true)
    }

    // Reserve the entire drop before committing the block edit or animal interaction.
    pub(super) fn spawn_loot(
        &self,
        pos: [f32; 3],
        items: &[Stack],
        xp: i32,
        commit: impl FnOnce() -> bool,
    ) -> bool {
        let mut drops = self.drops.0.lock().unwrap();
        if drops.len() + items.len() + usize::from(xp > 0) > MAX_DROPS || !commit() {
            return false;
        }
        for stack in items.iter().cloned() {
            let id = self.next_actor.fetch_add(1, Ordering::Relaxed);
            let bits = getrandom::u32().unwrap_or(0x80008000);
            let offset = |v: u16| f32::from(v) / 65535.0 * 0.2 - 0.1;
            let motion = [offset(bits as u16), 0.2, offset((bits >> 16) as u16)];
            drops.insert(id, Entity::new(stack, pos, motion, 10));
        }
        if xp > 0 {
            let id = self.next_actor.fetch_add(1, Ordering::Relaxed);
            drops.insert(id, Entity::orb(xp, pos));
        }
        true
    }

    // Called under Game::players, before normal pickup. Never collect a
    // pending take animation, an XP orb or more than the free slot capacity.
    pub(super) fn hopper_pickup(&self, pos: super::Pos) {
        let [x, y, z] = pos;
        let mut drops = self.drops.0.lock().unwrap();
        let mut updated = None;
        let mut remove = None;
        for (&actor, e) in drops.iter_mut() {
            let Payload::Item(stack) = &mut e.payload else {
                continue;
            };
            let [a, b, c] = e.position.map(|v| v.floor() as i32);
            if e.taken.is_some() || x != a || z != c || !(y..=y + 1).contains(&b) {
                continue;
            }
            let mut contents = self.terrain.container(pos);
            let amount = Arc::make_mut(&mut contents).collect_drop(stack);
            if amount == 0 {
                continue;
            }
            stack.count -= amount;
            updated = Some(contents);
            if stack.count == 0 {
                remove = Some(actor);
            }
            break;
        }
        if let Some(id) = remove {
            drops.remove(&id);
        }
        if let Some(contents) = updated {
            self.terrain.publish(pos, contents);
        }
    }
    pub fn tick_entities(&self) {
        let _span = self.timings.measure("entity_tick");
        let difficulty = {
            let mut env = self.terrain.environment.lock().unwrap();
            env.tick();
            env.difficulty
        };
        // Use the same lock order as inventory transactions so a pickup cannot
        // be claimed twice, even by players ticking on different WebRTC workers.
        let mut players = self.players.lock().unwrap();
        self.tick_actors(&mut players);
        for slot in players.values_mut() {
            slot.xp_cooldown = slot.xp_cooldown.saturating_sub(1);
            slot.emote.cooldown = slot.emote.cooldown.saturating_sub(1);
            slot.tick_liquid(&self.terrain);
            slot.tick_vitals(difficulty);
            if slot.active && !slot.dead && slot.vitals.health <= 0.0 && self.die(slot).is_err() {
                // Keep a live player and their inventory intact if the entity pool is full.
                slot.vitals.health = 1.0;
            }
            slot.validate_workbench(&self.terrain);
            slot.validate_container(&self.terrain);
            slot.sync_boat(self, None);
            slot.advance_mining(self);
            slot.animate_eating(self);
        }
        self.tick_blocks(players.values());
        self.tick_lids(players.values());
        self.tick_animals(&mut players);
        let mut drops = self.drops.0.lock().unwrap();
        let mut moving = Vec::new();
        drops.retain(|&actor, e| {
            e.lifetime = e.lifetime.saturating_sub(1);
            if e.lifetime == 0 || e.position[1] < -64.0 {
                return false;
            }
            if e.taken.is_some() {
                return true;
            }
            e.step(&self.terrain);
            e.delay = e.delay.saturating_sub(1);
            if matches!(e.payload, Payload::Orb { .. }) {
                return e.orb_tick(self, &mut players);
            }
            if e.checks_merge() {
                moving.push(actor);
            }
            true
        });
        merge::nearby(&mut drops, &moving);
        for e in drops.values_mut() {
            if e.taken.is_some() || e.delay != 0 || !matches!(e.payload, Payload::Item(_)) {
                continue;
            }
            for s in players
                .values_mut()
                .filter(|s| s.active && !s.dead && s.mode != GameMode::Spectator)
            {
                if !e.nearby(s.pose, s.movement.height()) {
                    continue;
                }
                let Payload::Item(stack) = &mut e.payload else {
                    unreachable!()
                };
                let mut inventory = (*s.inventory).clone();
                let Ok((_, given)) = inventory.collect_stack(stack) else {
                    continue;
                };
                if given == 0 {
                    continue;
                }
                s.inventory = Arc::new(inventory);
                s.inventory_dirty = true;
                stack.count -= given as u8;
                if stack.count == 0 {
                    e.taken = Some(s.actor);
                    e.lifetime = 5;
                    break;
                }
            }
        }
        drop(drops);
        drop(players);
        // Publish a complete world frame. Slow viewers skip stale frames.
        self.simulated.send_replace(());
    }
}
impl Session<'_> {
    pub(super) fn stacks(&mut self, requests: Vec<Request>) -> Packet {
        let mut players = self.game.players.lock().unwrap();
        let slot = players
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap();
        slot.validate_workbench(&self.game.terrain);
        slot.validate_container(&self.game.terrain);
        slot.sync_boat(self.game, None);
        let mut drops = self.game.drops.0.lock().unwrap();
        let capacity = if self.playing() && !slot.dead && slot.mode != GameMode::Spectator {
            (MAX_DROPS - drops.len()).min(32 - self.edits)
        } else {
            0
        };
        let creative = self.playing() && !slot.dead && slot.mode == GameMode::Creative;
        let inv = Arc::make_mut(&mut slot.inventory);
        let (packet, thrown, reward) = inv.batch(requests, creative, capacity);
        let xp = reward + inv.commit_container(&self.game.terrain);
        self.edits += thrown.len();
        for stack in thrown {
            let id = self.game.next_actor.fetch_add(1, Ordering::Relaxed);
            drops.insert(id, Entity::thrown(stack, slot.pose));
        }
        drop(drops); // actor pool precedes drops in the lock order
        inv.commit_boat(self.game);
        if xp > 0 {
            slot.pickup_xp(self.game, xp);
        }
        packet
    }
}
fn remove(id: u32) -> Packet {
    let mut p = Packet::new(0xe);
    p.int(id as i32);
    p
}
impl Visible {
    pub fn update(&mut self, pool: &Drops, view: &View, output: &mut Vec<Packet>) {
        let drops = pool.0.lock().unwrap();
        self.0.retain(|&id, _| {
            if let Some(e) = drops.get(&id) {
                if let Some(taker) = e.taken {
                    let mut p = Packet::new(0x11);
                    p.uint(id);
                    p.uint(taker);
                    output.push(p);
                } else if view.contains(e.position.map(|x| x.floor() as i32)) {
                    return true;
                }
            }
            output.push(remove(id));
            false
        });
        for (&id, e) in drops.iter() {
            if e.taken.is_some() || !view.contains(e.position.map(|x| x.floor() as i32)) {
                continue;
            }
            let state = (e.position, e.count());
            match self.0.insert(id, state) {
                None => output.push(e.spawn(id)),
                Some((_, count)) if count != e.count() => {
                    output.push(remove(id));
                    output.push(e.spawn(id));
                }
                Some((position, _)) if position != e.position => output.push(e.movement(id)),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::Item;

    #[test]
    fn filled_shulker_requires_drop_capacity_and_preserves_its_snapshot() -> anyhow::Result<()> {
        use crate::bedrock::inventory::{containers::Contents, Change, Inventory};
        let game = Game::new(&crate::config::Settings::parse("gamemode=survival").unwrap())?;
        let pos = [1, 4, 0];
        let item = Item::by_name("red_shulker_box").unwrap();
        let block = item.block as i32;
        let mut inv = Inventory::default();
        inv.apply_command(Change::Give(Item::by_name("diamond").unwrap(), 42))
            .unwrap();
        let contents = Contents::load(inv.save()?.1, Container::Shulker)?;
        assert!(game.terrain.move_shulker(pos, block, &contents, true));
        let stale = Contents::load(inv.save()?.1, Container::Shulker)?;
        assert!(!game.terrain.move_shulker(pos, block, &stale, false));
        let harvest = || game.harvest(pos, block, &[Stack::loose(item, 1)], 0);
        {
            let mut drops = game.drops.0.lock().unwrap();
            for i in 0..MAX_DROPS {
                drops.insert(u32::MAX - i as u32, Entity::orb(1, [0.; 3]));
            }
        }
        assert!(!harvest());
        assert_eq!(game.terrain.get(pos), block);
        assert!(Arc::ptr_eq(&game.terrain.container(pos), &contents));
        game.drops.0.lock().unwrap().clear();
        assert!(harvest());
        assert!(!harvest());
        assert_eq!(game.terrain.get(pos), AIR);
        assert!(game.terrain.container(pos).empty());
        assert_eq!(game.drops.count(), 1);
        let entity = game.drops.0.lock().unwrap().pop_first().unwrap().1;
        let Payload::Item(stack) = entity.payload else {
            panic!("missing box")
        };
        assert_eq!((stack.item, stack.count), (item, 1));
        assert_eq!(stack.packed, Some(contents));
        Ok(())
    }

    #[test]
    fn ore_and_xp_commit_together() -> anyhow::Result<()> {
        let game = Game::new(&crate::config::Settings::parse("gamemode=survival").unwrap())?;
        let pos = [1, 4, 0];
        let block = Item::by_name("diamond_ore").unwrap().block as i32;
        assert!(game.terrain.change(pos, AIR, block));
        let gem = Item::by_name("diamond").unwrap();
        let harvest = || game.harvest(pos, block, &[Stack::loose(gem, 3)], 7);
        {
            let mut drops = game.drops.0.lock().unwrap();
            for i in 1..MAX_DROPS {
                drops.insert(u32::MAX - i as u32, Entity::orb(1, [0.; 3]));
            }
        }
        assert!(!harvest());
        assert_eq!(game.terrain.get(pos), block);
        assert_eq!(game.drops.count(), MAX_DROPS - 1);
        game.drops.0.lock().unwrap().pop_last();
        assert!(harvest());
        assert_eq!(game.terrain.get(pos), AIR);
        game.drops.0.lock().unwrap().pop_last();
        game.drops.0.lock().unwrap().pop_last();
        assert!(!harvest());
        let drops = game.drops.0.lock().unwrap();
        assert_eq!(drops.len(), MAX_DROPS - 2);
        assert!(drops
            .values()
            .any(|e| matches!(&e.payload, Payload::Item(s) if s.item == gem && s.count == 3)));
        assert!(drops
            .values()
            .any(|e| matches!(e.payload, Payload::Orb { value: 7, .. })));
        Ok(())
    }
}
