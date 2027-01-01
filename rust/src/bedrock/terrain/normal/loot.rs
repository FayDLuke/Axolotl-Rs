//! PNX RandomizableContainer pools, rolled once per generated chest.
//! A position seed keeps results independent of exploration and opening order.
use super::{coords, offset, random, surface::block, Generator, Pos, Random, MIN};
use crate::bedrock::inventory::{
    containers::{Contents, EMPTY},
    Item, Stack,
};
use flate2::read::ZlibDecoder;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

#[derive(serde::Deserialize)]
struct Pool(i32, i32, Vec<Entry>);
#[derive(serde::Deserialize)]
struct Entry(String, i32, i32, i32);
static TABLES: LazyLock<HashMap<String, Vec<Pool>>> = LazyLock::new(|| {
    serde_json::from_reader(ZlibDecoder::new(
        &include_bytes!("../../../../protocol/2259/pnx_loot.zlib")[..],
    ))
    .unwrap()
});

fn roll(table: &str, mut rng: Random) -> Arc<Contents> {
    let mut slots = std::array::from_fn(|_| Stack::default());
    for Pool(min, max, entries) in &TABLES[table] {
        let total = entries.iter().map(|e| e.3).sum();
        for _ in 0..min + rng.bound(max - min + 1) {
            let mut pick = rng.bound(total);
            let Entry(name, lo, hi, _) = entries
                .iter()
                .find(|e| {
                    pick -= e.3;
                    pick < 0
                })
                .unwrap();
            let index = rng.bound(slots.len() as i32) as usize;
            let count = (lo + rng.bound(hi - lo + 1)) as u8;
            slots[index] = if name == "air" {
                Stack::default()
            } else {
                let item = Item::by_name(name).expect("registered loot item");
                Stack::loose(item, count.min(item.limit()))
            };
        }
    }
    let items = Contents::from_loot(slots);
    if items.empty() {
        EMPTY.clone()
    } else {
        items
    }
}

impl Generator {
    pub(in crate::bedrock::terrain) fn loot_table(
        &self,
        pos @ [x, y, z]: Pos,
    ) -> Option<&'static str> {
        self.current.as_ref()?;
        if !(MIN..320).contains(&y) {
            return None;
        }
        let chunk = self.chunk(coords(pos));
        let i = offset((x & 15) as usize, y, (z & 15) as usize);
        let (_, table) = chunk.loot.iter().rev().find(|(at, _)| *at == i)?;
        (chunk.blocks.get(i) == Some(&block("chest"))).then_some(*table)
    }
    pub(in crate::bedrock::terrain) fn loot(&self, pos @ [x, y, z]: Pos) -> Option<Arc<Contents>> {
        let table = self.loot_table(pos)?;
        let seed = if self.current.as_ref()?.villages.is_some() && !table.contains('.') {
            self.seed
                ^ 0x9E3779B97F4A7C15u64.wrapping_mul(x as u64)
                ^ 0xC2B2AE3D27D4EB4Fu64.wrapping_mul(y as u64)
                ^ 0x165667B19E3779F9u64.wrapping_mul(z as u64)
        } else {
            random::position(self.seed, x, y, z)
        };
        Some(roll(table, Random::new(seed)))
    }
}

#[test]
fn extracted_pools_use_persistent_items() {
    use crate::bedrock::inventory::containers::Container;
    assert_eq!(TABLES.len(), 40);
    for (name, pools) in TABLES.iter() {
        for Pool(_, _, entries) in pools {
            for Entry(id, _, _, _) in entries {
                assert!(id == "air" || Item::by_name(id).is_some(), "{name} {id}");
            }
        }
        for seed in 0..10 {
            let c = roll(name, Random::new(seed));
            let loaded = Contents::load(c.save().unwrap(), Container::Chest).unwrap();
            assert_eq!(loaded.save().unwrap().len(), c.save().unwrap().len());
        }
    }
}
