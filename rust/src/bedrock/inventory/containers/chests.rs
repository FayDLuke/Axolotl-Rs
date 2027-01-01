//! Like PNX BlockChest and DoubleChestInventory, each half owns 27 slots.
//! Derive pairs only for unambiguous rows of two matching blocks. No extra
//! world records or profile items are needed to reopen a saved pair.
use super::*;
use crate::bedrock::states;

pub(in crate::bedrock) fn chest(id: i32) -> bool {
    states::name(id)
        .is_some_and(|n| matches!(n, "chest" | "trapped_chest") || n.ends_with("copper_chest"))
}

impl Terrain {
    pub(in crate::bedrock) fn chest_pair(&self, pos: Pos) -> Option<[Pos; 2]> {
        self.read_blocks(|at| {
            let id = at(pos);
            if !chest(id) {
                return None;
            }
            let axis = match states::get(id, "minecraft:cardinal_direction")? {
                "north" | "south" => 0,
                "east" | "west" => 2,
                _ => return None,
            };
            let offset = |n| {
                let mut p = pos;
                p[axis] += n;
                p
            };
            let same = |i| at(offset(i)) == id;
            match (same(-1), same(1)) {
                (true, false) if !same(-2) => Some([offset(-1), pos]),
                (false, true) if !same(2) => Some([pos, offset(1)]),
                _ => None,
            }
        })
    }
    // Network little-endian NBT. Send only visual pairing, never inventory data.
    pub(in crate::bedrock) fn chest_nbt(&self, pos: Pos, p: &mut Packet) {
        p.raw(&[10, 0, 8]);
        p.string("id");
        p.string("Chest");
        let mut int = |key: &str, n| {
            p.raw(&[3]);
            p.string(key);
            p.int(n);
        };
        for (key, n) in ["x", "y", "z"].into_iter().zip(pos) {
            int(key, n);
        }
        if let Some([a, b]) = self.chest_pair(pos) {
            let other = if pos == a { b } else { a };
            int("pairx", other[0]);
            int("pairz", other[2]);
            p.raw(&[1]);
            p.string("pairlead");
            p.raw(&[u8::from(pos == a)]);
        }
        p.raw(&[0]);
    }
    pub(in crate::bedrock) fn chest_update(&self, pos: Pos) -> Packet {
        let mut p = Packet::new(0x38);
        for n in pos {
            p.int(n);
        }
        self.chest_nbt(pos, &mut p);
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{
        inventory::{Action, Change, Request, Slot as Target},
        world::BEDROCK,
        Game, Player,
    };
    use Container::Chest;
    fn chest_id() -> i32 {
        states::set(
            states::first("chest").unwrap(),
            "minecraft:cardinal_direction",
            "north",
        )
        .unwrap()
    }
    fn target(ui: u8, index: u8, id: i32) -> Target {
        Target {
            container: ui,
            slot: index,
            expected: id,
        }
    }
    fn move_item(inv: &mut Inventory, src: Target, dest: Target) -> Result<()> {
        inv.apply(
            &Request {
                id: -1,
                actions: vec![Action::Transfer(1, src, dest)],
            },
            false,
        )?;
        Ok(())
    }
    #[test]
    fn double_chest_crosses_chunk_border_and_preserves_half_after_split() -> Result<()> {
        let path = std::env::temp_dir().join(format!("double-{}", getrandom::u64().unwrap()));
        let [a, b] = [[-1, 4, 0], [0, 4, 0]];
        let chest = chest_id();
        {
            let mut t = Terrain::default();
            t.attach(&path, "flat")?;
            assert!(t.change(a, AIR, chest) && t.change(b, AIR, chest));
            assert_eq!(t.chest_pair(b), Some([a, b]));
            assert!(t.chunk(-1, 0).0.windows(8).any(|s| s == b"pairlead"));
            let mut inv = Inventory::default();
            let mut packets = vec![];
            inv.open_container(b, Chest, &t, 1, &mut packets)?;
            assert_eq!(packets.last().unwrap().0[..3], [0x31, 2, 54]);
            inv.apply_command(Change::Give(Item::by_name("diamond").unwrap(), 1))
                .unwrap();
            let id = inv.hand().stack.id;
            move_item(&mut inv, target(12, 0, id), target(7, 0, 0))?;
            inv.commit_container(&t);
            let src = target(7, 0, inv.slots[PERSONAL].id);
            assert!(move_item(&mut inv, src, target(7, 54, 0)).is_err());
            move_item(&mut inv, src, target(7, 53, 0))?;
            inv.commit_container(&t);
            assert!(t.container(a).empty() && !t.container(b).empty());
            assert_eq!(t.signal_from_inventory(a, Chest), 1);
            assert_eq!(t.save()?, 2);
        }
        {
            let mut t = Terrain::default();
            t.attach(&path, "flat")?;
            let mut inv = Inventory::default();
            inv.open_container(a, Chest, &t, 1, &mut vec![])?;
            assert_eq!(inv.slots[PERSONAL + 53].item.identifier(), Some("diamond"));
            assert!(inv.save()?.1.is_empty());
            assert!(t.change(a, chest, AIR));
            assert_eq!(t.chest_pair(b), None);
            assert_eq!(t.container(b).0[26].count, 1);
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }
    #[test]
    fn pair_is_symmetric_and_excludes_mismatches_and_ambiguous_rows() {
        let w = Terrain::default();
        let a = [1, 4, 0];
        let b = [2, 4, 0];
        let c = [3, 4, 0];
        let id = chest_id();
        w.change(a, AIR, id);
        for other in [
            states::first("trapped_chest").unwrap(),
            states::set(id, "minecraft:cardinal_direction", "east").unwrap(),
        ] {
            w.change(b, AIR, other);
            assert!(w.chest_pair(a).is_none() && w.chest_pair(b).is_none());
            w.change(b, other, AIR);
        }
        w.change(b, AIR, id);
        assert_eq!(w.chest_pair(a), Some([a, b]));
        w.change(c, AIR, id);
        for pos in [a, b, c] {
            assert!(w.chest_pair(pos).is_none());
        }
    }
    #[test]
    fn stale_second_half_invalidates_both_and_obstruction_closes_window() -> Result<()> {
        let game = Game::new(&crate::config::Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Test".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut players = game.players.lock().unwrap();
        let p = players.get_mut(&player.uuid).unwrap();
        let t = &game.terrain;
        for x in [1, 2] {
            t.change([x, 4, 0], AIR, chest_id());
        }
        let a = [1, 4, 0];
        let b = [2, 4, 0];
        Arc::make_mut(&mut p.inventory).open_container(a, Chest, t, 1, &mut vec![])?;
        let mut changed = Contents::default();
        changed.0[0] = Stack::loose(Item::by_name("diamond").unwrap(), 1);
        t.publish(b, Arc::new(changed));
        p.validate_container(t);
        assert!(p.inventory.viewed.is_none());
        p.sync_container(t, &mut vec![]);
        assert_eq!(p.inventory.slots[PERSONAL + 27].count, 1);
        t.change([2, 5, 0], AIR, BEDROCK);
        p.validate_container(t);
        assert!(p.inventory.container().is_none());
        assert!(!Chest.accessible(t, a) && !Chest.accessible(t, b));
        Ok(())
    }

    #[test]
    fn trapped_signal_tracks_viewer_count_and_closes() -> Result<()> {
        let g = Game::new(&crate::config::Settings::parse("").unwrap())?;
        let pos = [0, 4, 0];
        let dust = [1, 4, 0];
        g.terrain
            .change(pos, AIR, states::first("trapped_chest").unwrap());
        g.terrain
            .change(dust, AIR, states::first("redstone_wire").unwrap());
        let player = Arc::new(Player {
            name: "Trap".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        g.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut players = g.players.lock().unwrap();
        let p = players.get_mut(&player.uuid).unwrap();
        p.active = true;
        Arc::make_mut(&mut p.inventory).open_container(pos, Chest, &g.terrain, 1, &mut vec![])?;
        for n in [1, 2, 16, 0] {
            g.tick_lids(std::iter::repeat_n(&*p, n));
            g.tick_blocks(std::iter::empty());
            assert_eq!(
                states::number(g.terrain.get(dust), "redstone_signal"),
                Some(n.min(15) as u8)
            );
        }
        Ok(())
    }
}
