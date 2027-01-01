//! Server-side block breaking for the flat world and mapped basic building blocks.
mod catalog;
mod resources;
use super::{
    inventory::{Hand, Item, Kind},
    wire::Packet,
    world::{self, View},
    world_event::{level_event, Kind as Event},
    Effects, Game, Pos, Pose, Session, Slot, Terrain,
};
use crate::config::GameMode;
use std::collections::HashMap;

// Bedrock predicts the block disappearing on its own clock. Allow a short
// lead, but never give the miner credit for ticks the server hasn't run.
const MAX_LEAD_TICKS: u16 = 4;

#[derive(Clone)]
pub(super) enum PendingBreak {
    Waiting(Mining, u16),
    Correct(Pos),
}

#[derive(Clone)]
pub(super) struct Mining {
    pos: Pos,
    original: i32,
    product: Option<Item>,
    yield_rule: resources::Yield,
    hand: Hand,
    face: i32,
    base_rate: f64,
    rate: f64,
    progress: f64,
    fx_delay: u8,
    completed_ticks: u8,
}
impl Mining {
    fn start(pos: Pos, original: i32, face: i32, hand: Hand) -> Option<Self> {
        // BlockBreakInfo hardness * 20 ticks * 1.5 when harvestable, * 5 otherwise.
        let held = hand.stack.item;
        let silk = held.level("silk_touch") != 0;
        let mut yield_rule = resources::Yield::Single;
        let (base, product, kind): (u16, _, _) = match original {
            world::GRASS_BLOCK => (
                18,
                Some(Item::by_name(if silk { "grass_block" } else { "dirt" })?),
                Kind::Shovel,
            ),
            world::DIRT => (15, Some(Item::by_name("dirt")?), Kind::Shovel),
            _ => {
                let (item, name) = Item::by_block(original)?;
                match name {
                    "stone" | "andesite" | "granite" | "diorite" | "cobblestone"
                    | "smooth_stone" => {
                        let hard = matches!(name, "cobblestone" | "smooth_stone");
                        if held.mining_speed(Kind::Pickaxe) > 1 {
                            let drop = if name == "stone" && !silk {
                                Item::by_name("cobblestone")?
                            } else {
                                item
                            };
                            (if hard { 60 } else { 45 }, Some(drop), Kind::Pickaxe)
                        } else {
                            (if hard { 200 } else { 150 }, None, Kind::Pickaxe)
                        }
                    }
                    "chest" | "trapped_chest" => (75, Some(item), Kind::Axe),
                    _ if name.ends_with("copper_chest") => (90, Some(item), Kind::Pickaxe),
                    "grass_path" | "farmland" => (
                        if name == "grass_path" { 20 } else { 18 },
                        Some(Item::by_name("dirt")?),
                        Kind::Shovel,
                    ),
                    "mud" | "coarse_dirt" => (15, Some(item), Kind::Shovel),
                    _ if name.ends_with("_shulker_box") => (60, Some(item), Kind::Pickaxe),
                    _ if name.ends_with("_wool") => (24, Some(item), Kind::Shears),
                    "sand" | "red_sand" | "soul_sand" => (15, Some(item), Kind::Shovel),
                    _ if name.ends_with("_planks") || super::block_use::is_wood(name) => {
                        (60, Some(item), Kind::Axe)
                    }
                    _ => {
                        if let Some((ticks, product, rule)) = resources::harvest(name, item, held) {
                            yield_rule = rule;
                            (ticks, product, Kind::Pickaxe)
                        } else {
                            let (ticks, product, kind, rule) = catalog::harvest(name, item, held)?;
                            yield_rule = rule;
                            (ticks, product, kind)
                        }
                    }
                }
            }
        };
        let base_rate = f64::from(held.mining_speed(kind)) / f64::from(base);
        Some(Self {
            pos,
            original,
            hand,
            product,
            yield_rule,
            face,
            base_rate,
            rate: base_rate,
            progress: 0.,
            fx_delay: 0,
            completed_ticks: 0,
        })
    }
    // SurvivalBlockBreakHandler::calculateBreakProgressPerTick. Apply
    // modifiers before rounding so a changing effect preserves prior work.
    fn update_rate(&mut self, grounded: bool, effects: &Effects) {
        let haste = effects.level(3) as i32;
        let fatigue = effects.level(4) as i32;
        let mut rate = self.base_rate;
        if !grounded {
            rate /= 5.;
        }
        if haste > 0 {
            rate *= (1. + 0.2 * f64::from(haste)) * 1.2_f64.powi(haste);
        }
        if fatigue > 0 {
            rate *= 0.21_f64.powi(fatigue);
        }
        self.rate = rate.min(1.);
    }
    fn advance(&mut self, slot: &Slot, terrain: &Terrain) -> bool {
        if !slot.active
            || slot.dead
            || slot.mode != GameMode::Survival
            || self.hand != slot.inventory.hand()
            || !slot.eye_pose().reaches(self.pos, 7.0)
            || terrain.get(self.pos) != self.original
            || self.completed_ticks >= 40
        {
            return false;
        }
        self.update_rate(on_ground(slot.pose, terrain), &slot.effects);
        if self.complete() {
            self.completed_ticks += 1;
        } else {
            self.progress += self.rate;
        }
        true
    }
    fn near_completion(&self) -> bool {
        self.progress + f64::from(MAX_LEAD_TICKS) * self.rate >= 1. - 1e-12
    }
    fn complete(&self) -> bool {
        self.progress >= 1. - 1e-12
    }
    fn speed(&self) -> i32 {
        (65535. * self.rate) as i32
    }
    fn punch(&mut self, game: &Game) -> bool {
        if self.complete() {
            return false;
        }
        if self.fx_delay > 0 {
            self.fx_delay -= 1;
            return false;
        }
        self.fx_delay = 4;
        let pos = self.pos.map(|n| n as f32);
        // This server negotiates indexed block IDs, not hashed IDs.
        game.emit(pos, Event::Level(2014), self.original | (self.face << 24));
        game.emit(pos, Event::Sound("hit"), self.original);
        true
    }
}
pub(super) fn on_ground(pose: Pose, terrain: &Terrain) -> bool {
    let [x, y, z] = pose.position;
    let below = terrain.get([
        x.floor() as i32,
        (y - world::EYE_HEIGHT - 0.01).floor() as i32,
        z.floor() as i32,
    ]);
    below != world::AIR && super::fluids::liquid(below).is_none()
}
impl Slot {
    pub(super) fn wear_tool(&mut self, game: &Game, attack: bool) {
        if self.inventory.hand().stack.item.block == 0
            && self.inventory.hand().stack.count > 0
            && std::sync::Arc::make_mut(&mut self.inventory).wear(attack)
        {
            self.inventory_dirty = true;
            if self.inventory.hand().stack.count == 0 {
                game.emit(self.pose.feet(), Event::Sound("break"), -1);
            }
        }
    }
    pub(super) fn cancel_mining(&mut self) {
        self.mining = None;
        if let Some(PendingBreak::Waiting(m, _)) = &self.pending_break {
            self.pending_break = Some(PendingBreak::Correct(m.pos));
        }
    }
    fn finish_mining(&mut self, game: &Game, m: Mining) -> bool {
        if !game.allow_block(self, m.pos, m.original, false) {
            return false;
        }
        let held = m.hand.stack.item;
        let (mut items, xp) = if let resources::Yield::Special = m.yield_rule {
            (catalog::drops(m.original, m.product, held), 0)
        } else {
            let (stack, xp) = m.yield_rule.drops(m.product, held);
            (stack.into_iter().collect(), xp)
        };
        if let Some((partner, expected)) = game.terrain.dependent(m.pos, m.original) {
            if !game.allow_block(self, partner, expected, false) {
                return false;
            }
            if super::states::number(expected, "upper_block_bit").is_none() {
                items.extend(catalog::drops(
                    expected,
                    Item::by_block(expected).map(|v| v.0),
                    held,
                ));
            }
        }
        if !game.harvest(m.pos, m.original, &items, xp) {
            return false;
        }
        self.swings = self.swings.wrapping_add(1);
        self.vitals.exhaust(0.005);
        self.wear_tool(game, false);
        self.refresh_mining_hand(m.hand);
        true
    }
    // The same tool can change durability while mining (Mending or the
    // previous queued break). Only update snapshots of that exact hand.
    pub(super) fn refresh_mining_hand(&mut self, before: Hand) {
        let after = self.inventory.hand();
        if before == after || after.stack.count == 0 {
            return;
        }
        if let Some(m) = &mut self.mining {
            if m.hand == before {
                m.hand = after.clone();
            }
        }
        if let Some(PendingBreak::Waiting(m, _)) = &mut self.pending_break {
            if m.hand == before {
                m.hand = after;
            }
        }
    }
    pub(super) fn advance_mining(&mut self, game: &Game) {
        // A held button can already be targeting the next block. Keep its
        // start, but spend each server tick on at most one block.
        if let Some(PendingBreak::Waiting(mut m, remaining)) = self
            .pending_break
            .take_if(|b| matches!(b, PendingBreak::Waiting(..)))
        {
            self.pending_break = if !m.advance(self, &game.terrain) {
                Some(PendingBreak::Correct(m.pos))
            } else if m.complete() {
                let pos = m.pos;
                (!self.finish_mining(game, m)).then_some(PendingBreak::Correct(pos))
            } else if remaining > 1 {
                Some(PendingBreak::Waiting(m, remaining - 1))
            } else {
                Some(PendingBreak::Correct(m.pos))
            };
            return;
        }
        if let Some(mut m) = self.mining.take() {
            if !m.advance(self, &game.terrain) {
                return;
            }
            if m.punch(game) {
                self.swings = self.swings.wrapping_add(1);
            }
            self.mining = Some(m);
        }
    }
}
impl Session<'_> {
    pub(super) fn block_action(&mut self, action: i32, pos: Pos, face: i32, out: &mut Vec<Packet>) {
        let uuid = self.player.as_ref().unwrap().uuid;
        if matches!(action, 1 | 2) {
            let mut players = self.game.players.lock().unwrap();
            let player = players.get_mut(&uuid).unwrap();
            if player.mining.as_ref().is_some_and(|m| m.pos == pos) {
                player.mining = None
            }
            return;
        }
        if !matches!(action, 0 | 18 | 26 | 27)
            || !(0..6).contains(&face)
            || self.edits >= 32
            || !self.can_reach(pos)
        {
            return;
        }
        self.edits += 1;
        let mut players = self.game.players.lock().unwrap();
        let slot = players.get_mut(&uuid).unwrap();
        if slot.dead {
            return;
        }
        if action == 18 {
            if let Some(m) = slot.mining.as_mut().filter(|m| m.pos == pos) {
                m.face = face;
            }
            return;
        }
        let terrain = &self.game.terrain;
        let block = terrain.get(pos);
        if action == 0 && matches!(slot.mode, GameMode::Survival | GameMode::Creative) {
            let fire = super::fluids::adjacent(pos)[[0, 1, 4, 5, 2, 3][face as usize]];
            let id = terrain.get(fire);
            if super::states::name(id) == Some("fire")
                && self.game.allow_block(slot, fire, id, false)
            {
                terrain.change(fire, id, super::world::AIR);
                return;
            }
        }
        let hand = slot.inventory.hand();
        if matches!(&slot.pending_break, Some(PendingBreak::Waiting(m, _)) if m.pos == pos) {
            return;
        }
        if action != 26 {
            if slot.mode == GameMode::Survival
                && !slot
                    .mining
                    .as_ref()
                    .is_some_and(|m| m.pos == pos && m.original == block && m.hand == hand)
            {
                slot.mining = Mining::start(pos, block, face, hand);
                if let Some(m) = &mut slot.mining {
                    m.update_rate(on_ground(slot.pose, terrain), &slot.effects);
                }
            }
            return;
        }
        let changed = match slot.mode {
            GameMode::Creative => {
                block != world::AIR
                    && self.game.allow_block(slot, pos, block, false)
                    && terrain
                        .dependent(pos, block)
                        .is_none_or(|(p, id)| self.game.allow_block(slot, p, id, false))
                    && self.game.harvest(pos, block, &[], 0)
            }
            GameMode::Survival => {
                let Some(m) = slot.mining.take_if(|m| m.pos == pos) else {
                    out.push(terrain.update(pos));
                    return;
                };
                if m.hand != hand || m.original != block || slot.pending_break.is_some() {
                    false
                } else if m.complete() {
                    slot.finish_mining(self.game, m)
                } else if m.near_completion() {
                    slot.pending_break = Some(PendingBreak::Waiting(m, MAX_LEAD_TICKS));
                    return;
                } else {
                    false
                }
            }
            _ => false,
        };
        drop(players);
        if changed {
            self.flush_changes(out);
        } else {
            out.push(terrain.update(pos))
        }
    }
}

pub(super) fn blast_drops(id: i32) -> Vec<super::inventory::Stack> {
    // TNT has a 1 / power yield. The harvest transaction handles packed boxes separately.
    if getrandom::u32().unwrap_or(1) % 4 != 0 {
        return vec![];
    }
    let Some((item, _)) = Item::by_block(id) else {
        return vec![];
    };
    catalog::drops(id, Some(item), Item::default())
}

fn event(id: i32, pos: Pos, speed: i32) -> Packet {
    level_event(id, pos.map(|n| n as f32), speed)
}

#[derive(Default)]
pub(super) struct Cracks(HashMap<Pos, i32>);
impl Cracks {
    pub fn update(&mut self, slots: &[Slot], view: &View, out: &mut Vec<Packet>) {
        let mut next = HashMap::<Pos, i32>::new();
        for slot in slots {
            if let Some(m) = slot
                .mining
                .as_ref()
                .filter(|m| !m.complete() && view.contains(m.pos))
            {
                let speed = next.entry(m.pos).or_default();
                *speed = (*speed).max(m.speed());
            }
        }
        for &pos in self.0.keys() {
            if !next.contains_key(&pos) && view.contains(pos) {
                out.push(event(3601, pos, 0))
            }
        }
        for (&pos, &speed) in &next {
            match self.0.get(&pos) {
                None => out.push(event(3600, pos, speed)),
                Some(old) if *old != speed => out.push(event(3602, pos, speed)),
                _ => {}
            }
        }
        self.0 = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{
        inventory::{Change, Inventory},
        Game, Player,
    };
    use crate::config::Settings;
    use std::sync::Arc;
    #[test]
    fn survival_mining_covers_the_placeable_inventory() {
        let inv = Inventory::default();
        let mut missing = Vec::new();
        let mut count = 0;
        for (id, name) in Item::block_names() {
            let mining = Mining::start([0, 4, 0], id, 1, inv.hand());
            if matches!(name, "minecraft:bedrock" | "minecraft:end_portal_frame") {
                assert!(mining.is_none(), "{name}");
            } else if let Some(m) = mining {
                assert!(m.rate > 0. && m.rate.is_finite(), "{name}");
                count += 1;
            } else {
                missing.push(name);
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(count, 1204);
    }

    #[test]
    fn stone_harvest_and_silk_touch() {
        let stone = Item::by_name("stone").unwrap();
        let mine =
            |inv: &Inventory| Mining::start([0, 3, 0], stone.block as i32, 1, inv.hand()).unwrap();
        let mut inv = Inventory::default();
        assert_eq!(mine(&inv).product, None);
        inv.apply_command(Change::parse("give", "diamond_pickaxe").unwrap())
            .unwrap();
        assert_eq!((1. / mine(&inv).rate).ceil() as u16, 6);
        assert_eq!(mine(&inv).product, Item::by_name("cobblestone"));
        inv.apply_command(Change::parse("enchant", "efficiency 5").unwrap())
            .unwrap();
        inv.apply_command(Change::parse("enchant", "silk_touch").unwrap())
            .unwrap();
        assert_eq!((1. / mine(&inv).rate).ceil() as u16, 2);
        assert_eq!(mine(&inv).product, Some(stone));
        let grass = Mining::start([0, 3, 0], world::GRASS_BLOCK, 1, inv.hand()).unwrap();
        assert_eq!(grass.product.unwrap().block as i32, world::GRASS_BLOCK);
    }
    #[test]
    fn tool_break_sound_only_on_last_use() -> anyhow::Result<()> {
        let game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Tester".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut events = game.world_events.subscribe();
        let mut players = game.players.lock().unwrap();
        let slot = players.get_mut(&player.uuid).unwrap();
        Arc::make_mut(&mut slot.inventory)
            .apply_command(Change::parse("give", "wooden_pickaxe").unwrap())
            .unwrap();
        for _ in 0..29 {
            slot.wear_tool(&game, true);
        }
        slot.wear_tool(&game, false);
        assert_eq!(slot.inventory.hand().stack.count, 1);
        assert!(events.is_empty());
        slot.wear_tool(&game, false);
        assert_eq!(slot.inventory.hand().stack.count, 0);
        slot.wear_tool(&game, true);
        let mut view = world::View::default();
        view.request(
            &mut crate::bedrock::wire::Reader(&[4, 2]),
            &Settings::parse("").unwrap(),
            slot.pose.block(),
            &mut vec![],
        )?;
        view.tick(&game.terrain);
        let mut packets = vec![];
        crate::bedrock::world_event::receive(&mut events, &view, &mut packets);
        assert_eq!(packets.len(), 1);
        assert!(packets[0].0.starts_with(b"\x7b\x05break"));
        Ok(())
    }

    #[test]
    fn replacing_a_tool_cancels_mining() -> anyhow::Result<()> {
        let game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Tester".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        game.players
            .lock()
            .unwrap()
            .get_mut(&player.uuid)
            .unwrap()
            .active = true;
        assert!(game
            .targeted(None, "give", "Tester iron_shovel")
            .contains("Gave 1"));
        assert!(game
            .targeted(Some("Tester"), "enchant", "@s efficiency")
            .contains("permission"));
        {
            let mut players = game.players.lock().unwrap();
            let slot = players.get_mut(&player.uuid).unwrap();
            let [x, _, z] = slot.pose.block();
            slot.mining = Mining::start([x, 3, z], world::GRASS_BLOCK, 1, slot.inventory.hand());
            slot.advance_mining(&game);
            assert!(slot.mining.is_some());
        }
        game.targeted(None, "clear", "Tester");
        let mut players = game.players.lock().unwrap();
        let slot = players.get_mut(&player.uuid).unwrap();
        slot.advance_mining(&game);
        assert!(slot.mining.is_none());
        Ok(())
    }
}
