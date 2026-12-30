//! Server-side block breaking for the flat world and mapped basic building blocks.
use super::{
    inventory::{Hand, Item, Kind},
    wire::Packet,
    world::{self, View},
    Game, Pos, Pose, Session, Slot, Terrain,
};
use crate::config::GameMode;
use std::collections::HashMap;

// Bedrock predicts the block disappearing on its own clock. Allow a short
// lead, but never give the miner credit for ticks the server hasn't run.
const MAX_LEAD_TICKS: u16 = 4;

#[derive(Clone, Copy)]
pub(super) enum PendingBreak {
    Waiting(Mining, u16),
    Correct(Pos),
}

#[derive(Clone, Copy)]
pub(super) struct Mining {
    pos: Pos,
    original: i32,
    product: Option<Item>,
    hand: Hand,
    ticks: u16,
    // In fifths of a normal tick, so airborne players progress at 1/5 speed.
    progress: u16,
    grounded: bool,
}
impl Mining {
    fn start(pos: Pos, original: i32, pose: Pose, terrain: &Terrain, hand: Hand) -> Option<Self> {
        // BlockBreakInfo hardness * 20 ticks * 1.5 when harvestable, * 5 otherwise.
        let held = hand.stack.item;
        let silk = held.level("silk_touch") != 0;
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
                    "sand" | "red_sand" | "soul_sand" => (15, Some(item), Kind::Shovel),
                    _ if name.ends_with("_planks") || name.ends_with("_log") => {
                        (60, Some(item), Kind::Axe)
                    }
                    _ => return None,
                }
            }
        };
        let ticks = base.div_ceil(held.mining_speed(kind));
        Some(Self {
            pos,
            original,
            hand,
            product,
            ticks,
            progress: 0,
            grounded: on_ground(pose, terrain),
        })
    }
    fn advance(&mut self, slot: &Slot, terrain: &Terrain) -> bool {
        if !slot.active
            || slot.dead
            || slot.mode != GameMode::Survival
            || self.hand != slot.inventory.hand()
            || !slot.pose.reaches(self.pos, 7.0)
            || terrain.get(self.pos) != self.original
            || self.progress > self.ticks * 5 + 200
        {
            return false;
        }
        self.grounded = on_ground(slot.pose, terrain);
        self.progress += if self.grounded { 5 } else { 1 };
        true
    }
    fn near_completion(&self) -> bool {
        let per_tick = if self.grounded { 5 } else { 1 };
        self.progress + MAX_LEAD_TICKS * per_tick >= self.ticks * 5
    }
    fn complete(&self) -> bool {
        self.progress >= self.ticks * 5
    }
    fn speed(&self) -> i32 {
        65535 / (i32::from(self.ticks) * if self.grounded { 1 } else { 5 })
    }
}
pub(super) fn on_ground(pose: Pose, terrain: &Terrain) -> bool {
    let [x, y, z] = pose.position;
    terrain.get([
        x.floor() as i32,
        (y - world::EYE_HEIGHT - 0.01).floor() as i32,
        z.floor() as i32,
    ]) != world::AIR
}
impl Slot {
    pub(super) fn wear_tool(&mut self, attack: bool) {
        if self.inventory.hand().stack.item.block == 0
            && self.inventory.hand().stack.count > 0
            && std::sync::Arc::make_mut(&mut self.inventory).wear(attack)
        {
            self.inventory_dirty = true;
        }
    }
    pub(super) fn cancel_mining(&mut self) {
        self.mining = None;
        if let Some(PendingBreak::Waiting(m, _)) = self.pending_break {
            self.pending_break = Some(PendingBreak::Correct(m.pos));
        }
    }
    fn finish_mining(&mut self, game: &Game, m: Mining) -> bool {
        if !game.harvest(m.pos, m.original, m.product) {
            return false;
        }
        self.vitals.exhaust(0.005);
        self.wear_tool(false);
        // The next target may have started with this same tool before
        // durability was charged. Never transfer progress to another item.
        if let Some(next) = &mut self.mining {
            let hand = self.inventory.hand();
            if next.hand == m.hand && hand.stack.count > 0 {
                next.hand = hand;
            }
        }
        true
    }
    pub(super) fn advance_mining(&mut self, game: &Game) {
        // A held button can already be targeting the next block. Keep its
        // start, but spend each server tick on at most one block.
        if let Some(PendingBreak::Waiting(mut m, remaining)) = self.pending_break {
            self.pending_break = if !m.advance(self, &game.terrain) {
                Some(PendingBreak::Correct(m.pos))
            } else if m.complete() {
                (!self.finish_mining(game, m)).then_some(PendingBreak::Correct(m.pos))
            } else if remaining > 1 {
                Some(PendingBreak::Waiting(m, remaining - 1))
            } else {
                Some(PendingBreak::Correct(m.pos))
            };
            return;
        }
        if let Some(mut m) = self.mining {
            self.mining = m.advance(self, &game.terrain).then_some(m);
        }
    }
}
impl Session<'_> {
    pub(super) fn block_action(&mut self, action: i32, pos: Pos, face: i32, out: &mut Vec<Packet>) {
        let uuid = self.player.as_ref().unwrap().uuid;
        if matches!(action, 1 | 2) {
            let mut players = self.game.players.lock().unwrap();
            let player = players.get_mut(&uuid).unwrap();
            if player.mining.is_some_and(|m| m.pos == pos) {
                player.mining = None
            }
            return;
        }
        if !matches!(action, 0 | 26 | 27)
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
        let terrain = &self.game.terrain;
        let block = terrain.get(pos);
        let hand = slot.inventory.hand();
        if matches!(slot.pending_break, Some(PendingBreak::Waiting(m, _)) if m.pos == pos) {
            return;
        }
        if action != 26 {
            if slot.mode == GameMode::Survival
                && !slot
                    .mining
                    .is_some_and(|m| m.pos == pos && m.original == block && m.hand == hand)
            {
                slot.mining = Mining::start(pos, block, slot.pose, terrain, hand);
            }
            return;
        }
        let changed = match slot.mode {
            GameMode::Creative => terrain.change(pos, block, world::AIR),
            GameMode::Survival => {
                let Some(m) = slot.mining.filter(|m| m.pos == pos) else {
                    out.push(terrain.update(pos));
                    return;
                };
                slot.mining = None;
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

fn event(id: i32, pos: Pos, speed: i32) -> Packet {
    let mut p = Packet::new(0x19);
    p.int(id);
    for n in pos {
        p.float(n as f32)
    }
    p.int(speed);
    p
}

#[derive(Default)]
pub(super) struct Cracks(HashMap<Pos, i32>);
impl Cracks {
    pub fn update(&mut self, slots: &[Slot], view: &View, out: &mut Vec<Packet>) {
        let mut next = HashMap::<Pos, i32>::new();
        for slot in slots {
            if let Some(m) = slot
                .mining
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
    fn stone_harvest_and_silk_touch() {
        let terrain = Terrain::default();
        let stone = Item::by_name("stone").unwrap();
        let mine = |inv: &Inventory| {
            Mining::start(
                [0, 3, 0],
                stone.block as i32,
                Pose::default(),
                &terrain,
                inv.hand(),
            )
            .unwrap()
        };
        let mut inv = Inventory::default();
        assert_eq!(mine(&inv).product, None);
        inv.apply_command(Change::parse("give", "diamond_pickaxe").unwrap())
            .unwrap();
        assert_eq!(mine(&inv).ticks, 6);
        assert_eq!(mine(&inv).product, Item::by_name("cobblestone"));
        inv.apply_command(Change::parse("enchant", "efficiency 5").unwrap())
            .unwrap();
        inv.apply_command(Change::parse("enchant", "silk_touch").unwrap())
            .unwrap();
        assert_eq!(mine(&inv).ticks, 2);
        assert_eq!(mine(&inv).product, Some(stone));
        let grass = Mining::start(
            [0, 3, 0],
            world::GRASS_BLOCK,
            Pose::default(),
            &terrain,
            inv.hand(),
        )
        .unwrap();
        assert_eq!(grass.product.unwrap().block as i32, world::GRASS_BLOCK);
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
            slot.mining = Mining::start(
                [x, 3, z],
                world::GRASS_BLOCK,
                slot.pose,
                &game.terrain,
                slot.inventory.hand(),
            );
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
