//! Entity-backed chest windows. Never use a boat's position as a storage
//! key: it can move across chunks or be replaced by a different vehicle.
use super::*;
use crate::bedrock::Game;

impl Slot {
    pub(in crate::bedrock) fn open_boat(
        &mut self,
        game: &Game,
        id: u32,
        out: &mut Vec<Packet>,
    ) -> Result<bool> {
        let Some(source) = game.boat_contents(id, self) else {
            return Ok(false);
        };
        let inv = Arc::make_mut(&mut self.inventory);
        inv.request_window(Window::Boat(id), self.actor, out)?;
        if inv.open == Some(Window::Boat(id)) {
            inv.show_contents(source, None, Container::Chest, out)?;
        }
        Ok(true)
    }

    pub(in crate::bedrock) fn sync_boat(&mut self, game: &Game, out: Option<&mut Vec<Packet>>) {
        let Some(window @ Window::Boat(id)) = self.inventory.open else {
            return;
        };
        if let Some(current) = game.boat_contents(id, self) {
            if self
                .inventory
                .viewed
                .as_ref()
                .is_some_and(|prev| Arc::ptr_eq(prev, &current))
            {
                return;
            }
            // Invalidate stale network stack IDs before any new request.
            let inv = Arc::make_mut(&mut self.inventory);
            inv.forget_container();
            if let Some(out) = out {
                if inv
                    .show_contents(current, None, Container::Chest, out)
                    .is_ok()
                {
                    return;
                }
            } else {
                return;
            }
        }
        let inv = Arc::make_mut(&mut self.inventory);
        let _ = inv.close_inventory(self.actor, &mut Vec::new());
        self.inventory_dirty = true;
        let _ = self
            .inbox
            .lock()
            .unwrap()
            .deliver(inv.begin_close(window), false);
    }
}
impl Inventory {
    pub(in crate::bedrock) fn commit_boat(&mut self, game: &Game) {
        let (Some(Window::Boat(id)), Some(old)) = (self.open, &self.viewed) else {
            return;
        };
        let next = Contents::from_slots(&self.slots[PERSONAL..], Progress::default());
        if old.0 != next.0 {
            game.publish_cargo(id, next.clone());
            self.viewed = Some(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::{
            inventory::{Action, Change, Request, Slot as Target},
            Player,
        },
        config::Settings,
    };
    use std::sync::atomic::Ordering;
    use uuid::Uuid;

    fn game() -> Result<Game> {
        let game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        for i in 0..2 {
            let player = Arc::new(Player {
                name: format!("Sailor{i}"),
                uuid: Uuid::from_u128(i),
                skin: vec![],
                xuid: String::new(),
            });
            game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        }
        Ok(game)
    }
    fn transfer(put: bool, id: i32) -> Request {
        let hand = Target {
            container: 12,
            slot: 0,
            expected: if put { id } else { 0 },
        };
        let chest = Target {
            container: 7,
            slot: 26,
            expected: if put { 0 } else { id },
        };
        let (a, b) = if put { (hand, chest) } else { (chest, hand) };
        Request {
            id: -5,
            actions: vec![Action::Transfer(1, a, b)],
        }
    }
    #[test]
    fn cargo_round_trip_and_shared_viewer_validation() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("chest-boat-{}", getrandom::u64().unwrap()));
        std::fs::create_dir(&dir)?;
        {
            let mut g = game()?;
            g.actors.attach(&dir, &g.next_actor)?;
            let mut players = g.players.lock().unwrap();
            let pilot = players.get_mut(&Uuid::nil()).unwrap();
            let give = |p: &mut Slot, name: &str| {
                Arc::make_mut(&mut p.inventory)
                    .apply_command(Change::Give(Item::by_name(name).unwrap(), 1))
                    .unwrap()
            };
            give(pilot, "bamboo_chest_raft");
            let id = g.next_actor.load(Ordering::Relaxed);
            assert!(pilot.use_actor_item(&g, [0, 3, 2], [0, 4, 2], 1));
            assert_eq!(pilot.inventory.hand().stack.count, 0);
            let mut out = vec![];
            assert!(pilot.open_boat(&g, id, &mut out)?);
            assert_eq!(out[0].0, [0x2e, 2, 0, 0, 0, 0, (id * 2) as u8]);
            assert_eq!(out[1].0[..3], [0x31, 2, 27]);
            give(pilot, "oak_log");
            let inv = Arc::make_mut(&mut pilot.inventory);
            inv.apply(&transfer(true, inv.hand().stack.id), false)?;
            inv.commit_boat(&g);
            assert!(inv.save()?.1.is_empty());
            let viewer = players.get_mut(&Uuid::from_u128(1)).unwrap();
            assert!(viewer.open_boat(&g, id, &mut vec![])?);
            let stale = viewer.inventory.slots[PERSONAL + 26].id;
            let pilot = players.get_mut(&Uuid::nil()).unwrap();
            let inv = Arc::make_mut(&mut pilot.inventory);
            inv.apply(&transfer(false, inv.slots[PERSONAL + 26].id), false)?;
            inv.commit_boat(&g);
            let viewer = players.get_mut(&Uuid::from_u128(1)).unwrap();
            viewer.sync_boat(&g, None);
            assert!(Arc::make_mut(&mut viewer.inventory)
                .apply(&transfer(false, stale), false)
                .is_err());
            viewer.sync_boat(&g, Some(&mut vec![]));
            assert_eq!(viewer.inventory.slots[PERSONAL + 26].count, 0);
            viewer.pose.position[0] = 100.;
            viewer.sync_boat(&g, None);
            assert!(viewer.inventory.open.is_none());
            assert!(!viewer.open_boat(&g, id, &mut vec![])?);
            let inv = Arc::make_mut(&mut players.get_mut(&Uuid::nil()).unwrap().inventory);
            inv.apply(&transfer(true, inv.hand().stack.id), false)?;
            inv.commit_boat(&g);
            g.actors.save()?;
        }
        {
            let mut g = game()?;
            let id = g.next_actor.load(Ordering::Relaxed);
            g.actors.attach(&dir, &g.next_actor)?;
            let mut players = g.players.lock().unwrap();
            let p = players.get_mut(&Uuid::nil()).unwrap();
            assert!(p.open_boat(&g, id, &mut vec![])?);
            assert_eq!(
                p.inventory.slots[PERSONAL + 26].item.identifier(),
                Some("oak_log")
            );
            g.boat_action(id, p, true);
            assert_eq!(g.drops.count(), 2);
            p.sync_boat(&g, None);
            assert!(p.inventory.open.is_none());
            assert!(!p.open_boat(&g, id, &mut vec![])?);
            assert!(p.inventory.save()?.1.is_empty());
            g.boat_action(id, p, true);
            assert_eq!(g.drops.count(), 2);
        }
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn filled_boat_is_not_destroyed_when_only_one_drop_fits() -> Result<()> {
        let g = game()?;
        let mut players = g.players.lock().unwrap();
        let p = players.get_mut(&Uuid::nil()).unwrap();
        let id = g.next_actor.load(Ordering::Relaxed);
        Arc::make_mut(&mut p.inventory)
            .apply_command(Change::Give(Item::by_name("cherry_chest_boat").unwrap(), 1))
            .unwrap();
        assert!(p.use_actor_item(&g, [0, 3, 2], [0, 4, 2], 1));
        let mut cargo = Contents::default();
        let diamond = Stack::loose(Item::by_name("diamond").unwrap(), 1);
        cargo.0[0] = diamond.clone();
        g.publish_cargo(id, Arc::new(cargo));
        assert!(g.animal_drops([10., 4., 10.], &vec![diamond; 511], 0));
        g.boat_action(id, p, true);
        assert_eq!(g.drops.count(), 511);
        assert_eq!(g.boat_contents(id, p).unwrap().0[0].count, 1);
        Ok(())
    }
}
