//! One bounded storage window per viewer. Stack network IDs and prediction IDs are local
//! to a session. Only items and their contents cross into shared world storage.
use super::{Inventory, Item, Packet, SavedStack, Stack, Window, PERSONAL};
use crate::bedrock::{world::AIR, Pos, Slot, Terrain};
use crate::config::GameMode;
use anyhow::{ensure, Context, Result};
use std::sync::{Arc, LazyLock};

mod boats;
pub(in crate::bedrock) mod chests;
mod machines;
pub(in crate::bedrock) use machines::Progress;
pub(super) const CAPACITY: usize = 27;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::bedrock) enum Container {
    Chest,
    Ender,
    Shulker,
    Barrel,
    Furnace,
    Smoker,
    Blast,
    Brewing,
    Hopper,
    Dropper,
    Dispenser,
}

impl Item {
    pub(super) fn is_shulker(self) -> bool {
        self.vanilla_name()
            .is_some_and(|s| s.ends_with("_shulker_box") || s == "minecraft:shulker_box")
    }
}

impl Container {
    pub(in crate::bedrock) fn at(block: i32) -> Option<Self> {
        if block == AIR {
            return None;
        }
        if let Some(kind) = Self::machine(block) {
            return Some(kind);
        }
        let (item, name) = Item::by_block(block)?;
        match name {
            "chest" | "trapped_chest" => Some(Self::Chest),
            _ if name.ends_with("copper_chest") => Some(Self::Chest),
            "ender_chest" => Some(Self::Ender),
            _ if item.is_shulker() => Some(Self::Shulker),
            _ => None,
        }
    }

    pub(in crate::bedrock) fn accessible(self, terrain: &Terrain, [x, y, z]: Pos) -> bool {
        // Placed shulkers currently face up. The flat world treats solid blocks as cubes.
        if self == Self::Chest && y < 319 {
            if let Some(pair) = terrain.chest_pair([x, y, z]) {
                return pair
                    .into_iter()
                    .all(|[a, b, c]| terrain.get([a, b + 1, c]) == AIR);
            }
        }
        !matches!(self, Self::Chest | Self::Ender | Self::Shulker)
            || y == 319
            || terrain.get([x, y + 1, z]) == AIR
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(in crate::bedrock) struct Contents([Stack; CAPACITY], pub(in crate::bedrock) Progress);
pub(in crate::bedrock) static EMPTY: LazyLock<Arc<Contents>> = LazyLock::new(Arc::default);

impl Contents {
    pub(in crate::bedrock) fn loot(&self) -> impl Iterator<Item = Stack> + '_ {
        self.0
            .iter()
            .filter(|s| s.count != 0)
            .cloned()
            .map(Stack::into_drop)
    }
    fn from_slots(slots: &[Stack], progress: Progress) -> Arc<Self> {
        Arc::new(Self(
            std::array::from_fn(|i| Stack {
                item: slots[i].item,
                count: slots[i].count,
                packed: slots[i].packed.clone(),
                ..Stack::default()
            }),
            progress,
        ))
    }
    pub(in crate::bedrock) fn from_loot(slots: [Stack; CAPACITY]) -> Arc<Self> {
        Arc::new(Self(slots, Progress::default()))
    }
    // Bedrock's item preview uses zero-based slots and little-endian NBT.
    // Only authoritative storage is used when the box is placed again.
    pub(super) fn write_items(&self, extra: &mut Vec<u8>) {
        let occupied = self.0.iter().enumerate().filter(|(_, s)| s.count > 0);
        extra.extend_from_slice(b"\x09\x05\0Items\x0a");
        extra.extend_from_slice(&(occupied.clone().count() as i32).to_le_bytes());
        for (slot, stack) in occupied {
            extra.extend_from_slice(b"\x01\x04\0Slot");
            extra.push(slot as u8);
            extra.extend_from_slice(b"\x01\x05\0Count");
            extra.push(stack.count);
            extra.extend_from_slice(b"\x08\x04\0Name");
            let name = stack
                .item
                .vanilla_name()
                .expect("registered container item");
            extra.extend_from_slice(&(name.len() as u16).to_le_bytes());
            extra.extend_from_slice(name.as_bytes());
            extra.extend_from_slice(b"\x02\x06\0Damage");
            extra.extend_from_slice(&i16::from(stack.item.meta).to_le_bytes());
            if let Some(tag) = stack.item.tag() {
                extra.extend_from_slice(b"\x0a\x03\0tag");
                tag.write_fields(extra);
                extra.push(0);
            }
            extra.push(0);
        }
    }

    pub(in crate::bedrock) fn empty(&self) -> bool {
        self.0.iter().all(|s| s.count == 0)
    }
    pub(in crate::bedrock) fn save(&self) -> Result<Vec<SavedStack>> {
        // Reuse the profile item codec, including durability, variants and enchantments.
        let mut inv = Inventory::default();
        inv.slots[..CAPACITY].clone_from_slice(&self.0);
        Ok(inv.save()?.1)
    }
    pub(in crate::bedrock) fn load(saved: Vec<SavedStack>, kind: Container) -> Result<Arc<Self>> {
        let inv = Inventory::restore(0, saved, None)?;
        ensure!(
            inv.slots[kind.size()..].iter().all(|s| s.count == 0),
            "container overflow"
        );
        let mut contents = Self::default();
        contents.0.clone_from_slice(&inv.slots[..CAPACITY]);
        ensure!(
            kind != Container::Shulker || !contents.0.iter().any(|s| s.item.is_shulker()),
            "nested shulker box"
        );
        Ok(Arc::new(contents))
    }
}

impl Inventory {
    pub(in crate::bedrock) fn save_ender(&self) -> Result<Vec<SavedStack>> {
        if self.ender.empty() {
            return Ok(vec![]);
        }
        self.ender.save()
    }
    pub(in crate::bedrock) fn load_ender(&mut self, items: Vec<SavedStack>) -> Result<()> {
        self.ender = Contents::load(items, Container::Ender)?;
        Ok(())
    }
    pub(in crate::bedrock) fn container(&self) -> Option<(Pos, Container)> {
        match self.open {
            Some(Window::Storage(pos, kind)) => Some((pos, kind)),
            Some(Window::Double(a, _)) => Some((a, Container::Chest)),
            _ => None,
        }
    }
    pub(super) fn forget_container(&mut self) {
        self.viewed = None;
        self.second = None;
        self.slots[PERSONAL..].fill(Stack::default());
    }
    pub(in crate::bedrock) fn open_container(
        &mut self,
        pos: Pos,
        kind: Container,
        terrain: &Terrain,
        actor: u32,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        ensure!(kind.accessible(terrain, pos), "blocked container");
        let window =
            if let Some([a, b]) = terrain.chest_pair(pos).filter(|_| kind == Container::Chest) {
                out.push(terrain.chest_update(a));
                out.push(terrain.chest_update(b));
                Window::Double(a, b)
            } else {
                Window::Storage(pos, kind)
            };
        self.request_window(window, actor, out)?;
        if self.container().is_some() {
            self.refresh_container(terrain, out)?;
        }
        Ok(())
    }
    fn current(&self, terrain: &Terrain, pos: Pos, kind: Container) -> Arc<Contents> {
        if kind == Container::Ender {
            self.ender.clone()
        } else {
            terrain.container(pos)
        }
    }
    fn refresh_container(&mut self, terrain: &Terrain, out: &mut Vec<Packet>) -> Result<()> {
        let Some((pos, kind)) = self.container() else {
            return Ok(());
        };
        let source = self.current(terrain, pos, kind);
        let other = if let Some(Window::Double(_, b)) = self.open {
            Some(terrain.container(b))
        } else {
            None
        };
        self.show_contents(source, other, kind, out)
    }
    fn show_contents(
        &mut self,
        source: Arc<Contents>,
        other: Option<Arc<Contents>>,
        kind: Container,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        if other == self.second
            && self
                .viewed
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, &source))
        {
            return Ok(());
        }
        let mut next_id = self.next_id;
        let mut slots = source.0.to_vec();
        if let Some(second) = &other {
            slots.extend_from_slice(&second.0);
        }
        for s in &mut slots {
            if s.count > 0 {
                s.id = next_id;
                s.request = 0;
                next_id = next_id.checked_add(1).context("stack ID limit")?;
            }
        }
        self.slots[PERSONAL..PERSONAL + slots.len()].clone_from_slice(&slots);
        self.second = other;
        self.next_id = next_id;
        self.viewed = Some(source);
        out.push(self.contents(
            self.window,
            if self.second.is_some() {
                54
            } else {
                kind.size()
            },
        ));
        Ok(())
    }

    // Validation, staging and publishing all run under Game::players. A second
    // viewer must receive the new snapshot before another request is accepted.
    pub(in crate::bedrock) fn commit_container(&mut self, terrain: &Terrain) -> i32 {
        let Some((pos, kind)) = self.container() else {
            return 0;
        };
        let Some(old) = &self.viewed else { return 0 };
        let slots = &self.slots[PERSONAL..];
        if let (Some(Window::Double(a, b)), Some(second)) = (self.open, &self.second) {
            let first = Contents::from_slots(slots, Progress::default());
            let last = Contents::from_slots(&slots[CAPACITY..], Progress::default());
            if first.0 != old.0 || last.0 != second.0 {
                let [first, last] = terrain.publish_pair([a, b], [first, last]);
                self.viewed = Some(first);
                self.second = Some(last);
            }
            return 0;
        }
        if slots
            .iter()
            .zip(&old.0)
            .all(|(a, b)| a.item == b.item && a.count == b.count && a.packed == b.packed)
        {
            return 0;
        }
        let mut progress = self.current(terrain, pos, kind).1;
        if old.0[0].item != slots[0].item {
            progress.elapsed = 0;
        }
        // Only an accepted player request can cash out stored XP.
        // Automatic transfers keep it attached to the furnace.
        let xp = if matches!(
            kind,
            Container::Furnace | Container::Blast | Container::Smoker
        ) && slots[2].count < old.0[2].count
        {
            progress.claim()
        } else {
            0
        };
        let next = Contents::from_slots(slots, progress);
        if kind == Container::Ender {
            self.ender = next.clone();
            self.viewed = Some(next);
        } else {
            self.viewed = Some(terrain.publish(pos, next));
        }
        xp
    }
}

impl Slot {
    pub(in crate::bedrock) fn validate_container(&mut self, terrain: &Terrain) {
        let Some((pos, kind)) = self.inventory.container() else {
            return;
        };
        let pair_changed = kind == Container::Chest
            && terrain.chest_pair(pos)
                != match self.inventory.open {
                    Some(Window::Double(a, b)) => Some([a, b]),
                    _ => None,
                };
        if self.dead
            || pair_changed
            || self.mode == GameMode::Spectator
            || !self.pose.reaches(pos, 8.)
            || Container::at(terrain.get(pos)) != Some(kind)
            || !kind.accessible(terrain, pos)
        {
            let inv = Arc::make_mut(&mut self.inventory);
            let _ = inv.close_inventory(self.actor, &mut Vec::new());
            self.inventory_dirty = true;
            let close = inv.begin_close(Window::Storage(pos, kind));
            let _ = self.inbox.lock().unwrap().deliver(close, false);
        } else {
            let current = self.inventory.current(terrain, pos, kind);
            let stale_second = matches!(self.inventory.open,Some(Window::Double(_,b)) if self.inventory.second.as_ref().is_some_and(|old|old.0!=terrain.container(b).0));
            if stale_second
                || self
                    .inventory
                    .viewed
                    .as_ref()
                    .is_some_and(|old| !Arc::ptr_eq(old, &current) && old.0 != current.0)
            {
                Arc::make_mut(&mut self.inventory).forget_container();
            }
        }
    }

    pub(in crate::bedrock) fn sync_container(&mut self, terrain: &Terrain, out: &mut Vec<Packet>) {
        self.validate_container(terrain);
        self.machine_data(terrain, out);
        if self.inventory.container().is_some() && self.inventory.viewed.is_none() {
            let inv = Arc::make_mut(&mut self.inventory);
            if inv.refresh_container(terrain, out).is_err() {
                if let Some(window) = inv.open.take() {
                    out.push(inv.begin_close(window));
                }
            }
        }
    }
}

impl crate::bedrock::Game {
    pub(in crate::bedrock) fn tick_lids<'a>(&self, players: impl Iterator<Item = &'a Slot>) {
        let mut trapped = std::collections::HashMap::new();
        let current: std::collections::HashMap<_, _> = players
            .filter(|slot| slot.active && !slot.dead)
            .flat_map(|slot| {
                let second = if let Some(Window::Double(_, b)) = slot.inventory.open {
                    Some((b, Container::Chest))
                } else {
                    None
                };
                slot.inventory.container().into_iter().chain(second)
            })
            .filter(|(_, kind)| {
                matches!(
                    kind,
                    Container::Chest | Container::Ender | Container::Shulker
                )
            })
            .inspect(|&(pos, kind)| {
                if kind == Container::Chest
                    && crate::bedrock::states::name(self.terrain.get(pos)) == Some("trapped_chest")
                {
                    let count = trapped.entry(pos).or_insert(0u8);
                    *count = (*count + 1).min(15);
                }
            })
            .collect();
        self.terrain.trapped_power(trapped);
        let mut previous = self.open_lids.lock().unwrap();
        for (&pos, &kind) in previous.iter() {
            if current.get(&pos) != Some(&kind) {
                self.animate_lid(pos, kind, false);
            }
        }
        for (&pos, &kind) in &current {
            if previous.get(&pos) != Some(&kind) {
                self.animate_lid(pos, kind, true);
            }
        }
        *previous = current;
    }
    fn animate_lid(&self, pos: Pos, kind: Container, open: bool) {
        use crate::bedrock::world_event::Kind;
        let sound = match (kind, open) {
            (Container::Chest, true) => "chest.open",
            (Container::Chest, false) => "chest.closed",
            (Container::Ender, true) => "enderchest.open",
            (Container::Ender, false) => "enderchest.closed",
            (Container::Shulker, true) => "shulkerbox.open",
            (Container::Shulker, false) => "shulkerbox.closed",
            _ => return,
        };
        let center = pos.map(|n| n as f32 + 0.5);
        self.emit(center, Kind::Lid(pos), i32::from(open));
        self.emit(center, Kind::Sound(sound), -1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{
        inventory::{Action, Change, Request, Slot as Target},
        Game, Player,
    };
    const POS: Pos = [2, 4, 0];

    fn transfer(take: bool, expected: i32, ui: u8) -> Request {
        let hand = Target {
            container: 12,
            slot: 0,
            expected: if take { 0 } else { expected },
        };
        let storage = Target {
            container: ui,
            slot: 0,
            expected: if take { expected } else { 0 },
        };
        let (from, to) = if take {
            (storage, hand)
        } else {
            (hand, storage)
        };
        Request {
            id: -1,
            actions: vec![Action::Transfer(1, from, to)],
        }
    }
    fn deposit(inv: &mut Inventory, terrain: &Terrain, name: &str, ui: u8) -> Result<()> {
        inv.apply_command(Change::Give(Item::by_name(name).unwrap(), 1))
            .unwrap();
        inv.apply(&transfer(false, inv.hand().stack.id, ui), false)?;
        inv.commit_container(terrain);
        Ok(())
    }

    #[test]
    fn ender_storage_is_private_and_survives_death_and_reload() -> Result<()> {
        let world = Terrain::default();
        let mut a = Inventory::default();
        let mut b = Inventory::default();
        a.open_container(POS, Container::Ender, &world, 1, &mut vec![])?;
        deposit(&mut a, &world, "strong_healing_potion", 7)?;
        assert!(world.container(POS).empty());
        b.open_container(POS, Container::Ender, &world, 2, &mut vec![])?;
        assert_eq!(b.slots[PERSONAL].count, 0);
        assert!(a.save()?.1.is_empty());
        assert!(a.take_on_death().is_empty());
        let mut rejoined = Inventory::default();
        rejoined.load_ender(a.save_ender()?)?;
        rejoined.open_container([4, 4, 0], Container::Ender, &world, 3, &mut vec![])?;
        let id = rejoined.slots[PERSONAL].id;
        rejoined.apply(&transfer(true, id, 7), false)?;
        rejoined.commit_container(&world);
        assert_eq!(
            rejoined.hand().stack.item,
            Item::by_name("strong_healing_potion").unwrap()
        );
        assert!(rejoined.save_ender()?.is_empty());
        Ok(())
    }

    #[test]
    fn shared_chest_rejects_stale_view_and_closes_out_of_reach() -> Result<()> {
        let game = Game::new(&crate::config::Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Builder".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut players = game.players.lock().unwrap();
        let p = players.get_mut(&player.uuid).unwrap();
        let world = &game.terrain;
        let block = Item::by_name("chest").unwrap().block as i32;
        assert!(world.change(POS, AIR, block));
        let mut a = Inventory::default();
        a.open_container(POS, Container::Chest, world, 1, &mut vec![])?;
        deposit(&mut a, world, "diamond", 7)?;
        assert!(!world.change(POS, block, AIR));
        Arc::make_mut(&mut p.inventory).open_container(
            POS,
            Container::Chest,
            world,
            2,
            &mut vec![],
        )?;
        let stale = p.inventory.slots[PERSONAL].id;
        a.apply(&transfer(true, a.slots[PERSONAL].id, 7), false)?;
        a.commit_container(world);
        p.validate_container(world);
        assert!(Arc::make_mut(&mut p.inventory)
            .apply(&transfer(true, stale, 7), false)
            .is_err());
        let mut packets = vec![];
        p.sync_container(world, &mut packets);
        assert_eq!(packets[0].0[..3], [0x31, 2, 27]);
        assert_eq!(p.inventory.slots[PERSONAL].count, 0);
        p.pose.position[0] = 30.;
        p.validate_container(world);
        assert!(p.inventory.container().is_none());
        assert!(world.change(POS, block, AIR));
        Ok(())
    }

    #[test]
    fn container_block_items_survive_world_restart() -> Result<()> {
        let path = std::env::temp_dir().join(format!("container-{}", getrandom::u64().unwrap()));
        let cases = [
            ("chest", Container::Chest, 7, [1, 4, 1], "oak_log"),
            (
                "red_shulker_box",
                Container::Shulker,
                30,
                [2, 4, 1],
                "oak_leaves",
            ),
            ("trapped_chest", Container::Chest, 7, [3, 4, 1], "stone"),
        ];
        {
            let mut world = Terrain::default();
            world.attach(&path, "flat")?;
            for (name, kind, ui, pos, item) in cases {
                assert!(world.change(pos, AIR, Item::by_name(name).unwrap().block as i32));
                let mut inv = Inventory::default();
                inv.open_container(pos, kind, &world, 1, &mut vec![])?;
                deposit(&mut inv, &world, item, ui)?;
            }
            assert_eq!(world.save()?, 1);
        }
        for _ in 0..2 {
            let mut world = Terrain::default();
            world.attach(&path, "flat")?;
            for (_, kind, ui, pos, item) in cases {
                let mut inv = Inventory::default();
                inv.open_container(pos, kind, &world, 1, &mut vec![])?;
                inv.apply(&transfer(true, inv.slots[PERSONAL].id, ui), false)?;
                assert_eq!(inv.hand().stack.item, Item::by_name(item).unwrap());
                assert_eq!(inv.hand().stack.count, 1);
            }
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn packed_shulker_survives_player_and_chest_saves_and_item_transfers() -> Result<()> {
        let mut cargo = Inventory::default();
        for cmd in ["diamond_pickaxe", "oak_log 64", "strong_healing_potion"] {
            cargo
                .apply_command(Change::parse("give", cmd).unwrap())
                .unwrap();
        }
        cargo
            .apply_command(Change::parse("enchant", "mending").unwrap())
            .unwrap();
        cargo.slots.swap(2, 26);
        let contents = Contents::load(cargo.save()?.1, Container::Shulker)?;
        let mut stack = Stack::loose(Item::by_name("blue_shulker_box").unwrap(), 1);
        stack.packed = Some(contents);
        let mut inv = Inventory::default();
        inv.collect_stack(&stack).unwrap();
        inv.slots.swap(0, super::super::CURSOR);
        let raw = fastnbt::to_bytes(&inv.save()?.1[0])?;
        let mut inv = Inventory::restore(0, vec![fastnbt::from_bytes(&raw)?], None)?;
        assert_eq!(inv.hand().stack.packed, stack.packed);
        let path = std::env::temp_dir().join(format!("packed-{}", getrandom::u64().unwrap()));
        {
            let mut world = Terrain::default();
            world.attach(&path, "flat")?;
            let chest = Item::by_name("chest").unwrap().block as i32;
            assert!(world.change(POS, AIR, chest));
            inv.open_container(POS, Container::Chest, &world, 1, &mut vec![])?;
            inv.apply(&transfer(false, inv.hand().stack.id, 7), false)?;
            inv.commit_container(&world);
            assert!(inv.hand().stack.packed.is_none());
            assert!(!world.change(POS, chest, AIR));
            assert_eq!(world.save()?, 1);
        }
        {
            let mut world = Terrain::default();
            world.attach(&path, "flat")?;
            let mut inv = Inventory::default();
            inv.open_container(POS, Container::Chest, &world, 2, &mut vec![])?;
            inv.apply(&transfer(true, inv.slots[PERSONAL].id, 7), false)?;
            inv.commit_container(&world);
            assert!(world.container(POS).empty());
            let source = Target {
                container: 12,
                slot: 0,
                expected: inv.hand().stack.id,
            };
            let req = Request {
                id: -3,
                actions: vec![Action::Drop(1, source)],
            };
            let (_, drops, _) = inv.stage(&req, false, 1)?;
            assert_eq!(drops, vec![stack.clone()]);
            assert_eq!(inv.hand().stack.count, 0);
            inv.collect_stack(&drops[0]).unwrap();
            assert_eq!(inv.take_on_death(), vec![stack]);
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn shulker_nesting_fails_atomically_and_contents_survive_restart() -> Result<()> {
        let path = std::env::temp_dir().join(format!("container-{}", getrandom::u64().unwrap()));
        let block = Item::by_name("red_shulker_box").unwrap().block as i32;
        {
            let mut world = Terrain::default();
            world.attach(&path, "flat")?;
            assert!(world.change(POS, AIR, block));
            let mut inv = Inventory::default();
            inv.open_container(POS, Container::Shulker, &world, 1, &mut vec![])?;
            assert!(deposit(&mut inv, &world, "blue_shulker_box", 30).is_err());
            assert_eq!(inv.hand().stack.count, 1);
            assert!(world.container(POS).empty());
            inv.apply_command(Change::Clear(None, -1)).unwrap();
            deposit(&mut inv, &world, "diamond_sword", 30)?;
            assert_eq!(world.save()?, 1);
        }
        {
            let mut world = Terrain::default();
            world.attach(&path, "flat")?;
            let mut inv = Inventory::default();
            inv.open_container(POS, Container::Shulker, &world, 2, &mut vec![])?;
            assert_eq!(
                inv.slots[PERSONAL].item,
                Item::by_name("diamond_sword").unwrap()
            );
            inv.apply(&transfer(true, inv.slots[PERSONAL].id, 30), false)?;
            inv.commit_container(&world);
            assert_eq!(world.save()?, 1);
        }
        {
            let mut world = Terrain::default();
            world.attach(&path, "flat")?;
            assert!(world.container(POS).empty());
            assert!(world.change(POS, block, AIR));
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }
}
