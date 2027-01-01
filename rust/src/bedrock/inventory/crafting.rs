//! CraftingDataPacket and atomic personal and workbench crafting for protocol 2259.
use super::{
    Inventory, Item, Packet, Reader, Stack, Station, Window, CURSOR, GRID, MAIN, PERSONAL, SIZE,
};
use anyhow::{ensure, Context, Result};
use std::sync::LazyLock;

pub(super) static MATERIALS: LazyLock<Vec<i16>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../protocol/2259/materials.json")).unwrap()
});

struct Recipe {
    station: Option<Station>,
    width: usize,
    inputs: Vec<&'static str>,
    output: Item,
    count: u8,
}
static RECIPES: LazyLock<Vec<Recipe>> = LazyLock::new(|| {
    type Record = (usize, Vec<&'static str>, &'static str, u32, u8);
    [
        (None, include_str!("../../../protocol/2259/recipes.json")),
        (
            Some(Station::Cutter),
            include_str!("../../../protocol/2259/stonecutter.json"),
        ),
        (
            Some(Station::Smith),
            include_str!("../../../protocol/2259/smithing.json"),
        ),
    ]
    .into_iter()
    .flat_map(|(station, src)| {
        serde_json::from_str::<Vec<Record>>(src)
            .unwrap()
            .into_iter()
            .map(move |(width, inputs, name, block, count)| {
                let output = if block == 0 {
                    Item::by_name(name).unwrap()
                } else {
                    Item::by_block(block as i32).unwrap().0
                };
                assert!((1..=output.limit()).contains(&count));
                Recipe {
                    station,
                    width,
                    inputs,
                    output,
                    count,
                }
            })
    })
    .collect()
});
pub(super) fn station_input(kind: Station, i: usize, item: Item) -> bool {
    RECIPES
        .iter()
        .rev()
        .take_while(|r| r.station.is_some())
        .any(|r| r.station == Some(kind) && r.inputs.get(i).is_some_and(|name| matches(name, item)))
}
fn write_result(p: &mut Packet, recipe: &Recipe) {
    p.int(i32::from(recipe.output.id));
    p.raw(&[recipe.count, 0, 0]);
    p.int(recipe.output.block as i32);
    p.bytes(&[0; 10]);
}
static NETWORK: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut p = Packet::new(0x34);
    for shaped in [true, false] {
        let list = RECIPES
            .iter()
            .enumerate()
            .filter(|(_, r)| r.station != Some(Station::Smith) && (r.width != 0) == shaped);
        p.uint(list.clone().count() as u32);
        for (index, recipe) in list {
            let id = index as u32 + 1;
            p.string(&format!("00000000-0000-4000-8000-{id:012x}"));
            if shaped {
                p.int(recipe.width as i32);
                p.int((recipe.inputs.len() / recipe.width) as i32);
            }
            p.uint(recipe.inputs.len() as u32);
            for input in &recipe.inputs {
                if input.is_empty() {
                    p.raw(&[0]);
                    p.int(32767);
                    p.int(0);
                } else {
                    p.raw(&[1]);
                    if let Some(tag) = input.strip_prefix('#') {
                        p.string("item_tag");
                        p.string(tag);
                    } else {
                        p.string("name");
                        p.string(input);
                    }
                    p.int(32767);
                    p.int(1);
                }
            }
            p.uint(1);
            write_result(&mut p, recipe);
            p.raw(&[0; 16]);
            p.string(if recipe.station.is_some() {
                "stonecutter"
            } else {
                "crafting_table"
            });
            p.int(50);
            if shaped {
                p.raw(&[1]);
            }
            p.raw(&[1, 2, 0]); // optional, always unlocked, no unlocking ingredients
            p.uint(id);
        }
    }
    p.raw(&[0; 4]); // multi, user data and chemistry
    let upgrades = RECIPES
        .iter()
        .enumerate()
        .filter(|(_, r)| r.station == Some(Station::Smith));
    p.uint(upgrades.clone().count() as u32);
    for (i, r) in upgrades {
        let id = i as u32 + 1;
        p.string(&format!("00000000-0000-4000-8000-{id:012x}"));
        for slot in [2, 0, 1] {
            // protocol order: template, equipment, material
            p.raw(&[1]);
            p.string("name");
            p.string(r.inputs[slot]);
            p.int(32767);
            p.int(1);
        }
        write_result(&mut p, r);
        p.string("smithing_table");
        p.uint(id);
    }
    p.raw(&[0; 4]); // trim, potions and reducer
    p.raw(&[1]);
    p.0
});

// Auto-craft and legacy result descriptors are predictions only. Never use
// client counts, tags or output IDs to construct items.
pub(super) fn predictions(r: &mut Reader<'_>, results: bool) -> Result<()> {
    let count = r.uint()?;
    ensure!(count <= 100, "too many recipe descriptors");
    for _ in 0..count {
        match (r.uint()?, r.byte()?) {
            (0, 0) => {}
            (1, 1) => {
                r.string()?;
                r.int()?;
            }
            (2, 2) => {
                r.string()?;
                r.take(2)?;
            }
            (3, 3) => {
                r.string()?;
            }
            _ => anyhow::bail!("invalid ingredient descriptor"),
        }
        r.take(2)?;
        if results {
            r.uint()?;
            r.bytes()?;
        }
    }
    if results {
        r.byte()?;
    }
    Ok(())
}

static TAGS: LazyLock<std::collections::HashMap<&str, Vec<&str>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../protocol/2259/recipe_tags.json")).unwrap()
});

fn matches(input: &str, item: Item) -> bool {
    if input.is_empty() {
        return item.id == 0;
    }
    let Some(name) = item.vanilla_name() else {
        return false;
    };
    if let Some(tag) = input.strip_prefix('#') {
        return TAGS.get(tag).is_some_and(|names| names.contains(&name));
    }
    name == input
}

impl Recipe {
    // Each manual-grid cell owes exactly one ingredient per repetition. Allow
    // mirrored and translated shapes, but never consume a substitute slot.
    fn layout(&self, grid: &[Stack], side: usize) -> Option<[Option<usize>; 9]> {
        if self.width == 0 {
            let mut indices = [None; 9];
            for (i, ingredient) in self.inputs.iter().enumerate() {
                let cell = (0..grid.len())
                    .find(|&j| indices[j].is_none() && matches(ingredient, grid[j].item))?;
                indices[cell] = Some(i);
            }
            return (0..grid.len())
                .all(|j| indices[j].is_some() || grid[j].count == 0)
                .then_some(indices);
        }
        let height = self.inputs.len() / self.width;
        for x in 0..=side - self.width {
            for y in 0..=side - height {
                for reverse in [false, true] {
                    let mut indices = [None; 9];
                    for (i, input) in self.inputs.iter().enumerate() {
                        if input.is_empty() {
                            continue;
                        }
                        let col = i % self.width;
                        let dx = if reverse { self.width - 1 - col } else { col };
                        indices[side * (y + i / self.width) + x + dx] = Some(i);
                    }
                    if (0..grid.len()).all(|j| match indices[j] {
                        Some(i) => matches(self.inputs[i], grid[j].item),
                        None => grid[j].count == 0,
                    }) {
                        return Some(indices);
                    }
                }
            }
        }
        None
    }
}

pub(super) struct Craft {
    recipe: &'static Recipe,
    output: Item,
    cells: Option<[Option<usize>; 9]>,
    owed: [u8; 9],
    remaining: u16,
}
impl Craft {
    pub fn begin(
        id: u32,
        reps: u8,
        auto: bool,
        slots: &[Stack; SIZE],
        window: Option<Window>,
    ) -> Result<Self> {
        ensure!(id > 0 && reps > 0, "invalid craft");
        let recipe = RECIPES.get((id - 1) as usize).context("unknown recipe")?;
        let station = match window {
            Some(Window::Station(_, s)) => Some(s),
            _ => None,
        };
        ensure!(recipe.station == station, "wrong workstation");
        let side = if matches!(window, Some(Window::Workbench(_))) {
            3
        } else {
            2
        };
        ensure!(
            recipe.width <= side
                && recipe.inputs.len() <= side * side
                && (recipe.width == 0 || recipe.inputs.len() / recipe.width <= side),
            "requires a workbench"
        );
        let cells = if recipe.station.is_some() {
            let mut layout = [None; 9];
            for (i, name) in recipe.inputs.iter().enumerate() {
                ensure!(
                    matches(name, slots[GRID + i].item),
                    "missing workstation ingredient"
                );
                layout[i] = Some(i);
            }
            Some(layout)
        } else if auto {
            None
        } else {
            Some(
                recipe
                    .layout(&slots[GRID..GRID + side * side], side)
                    .context("incorrect crafting grid")?,
            )
        };
        let mut owed = [0; 9];
        for (i, name) in recipe.inputs.iter().enumerate() {
            if !name.is_empty() {
                owed[i] = reps;
            }
        }
        let mut output = recipe.output;
        if station == Some(Station::Smith) {
            ensure!(reps == 1, "single upgrade only");
            output.damage = slots[GRID].item.damage;
            output.levels = slots[GRID].item.levels;
        }
        Ok(Self {
            recipe,
            output,
            cells,
            owed,
            remaining: u16::from(reps) * u16::from(recipe.count),
        })
    }
    pub fn consume(&mut self, index: usize, item: Item, mut count: u8) -> Result<()> {
        if self.recipe.station == Some(Station::Smith) && index == GRID {
            ensure!(
                item.damage == self.output.damage && item.levels == self.output.levels,
                "changed equipment"
            );
        }
        ensure!(!(MAIN..GRID).contains(&index), "invalid ingredient source");
        let cell = if let Some(cells) = self.cells {
            ensure!(index >= GRID, "manual recipe requires grid");
            Some(cells[index - GRID].context("empty cell")?)
        } else {
            None
        };
        for (i, name) in self.recipe.inputs.iter().enumerate() {
            if cell.is_none_or(|c| c == i) && self.owed[i] > 0 && matches(name, item) {
                let n = count.min(self.owed[i]);
                self.owed[i] -= n;
                count -= n;
                if count == 0 {
                    return Ok(());
                }
            }
        }
        anyhow::bail!("unexpected ingredient")
    }
    pub fn take(&mut self, n: u8) -> Result<Item> {
        ensure!(self.owed == [0; 9], "unpaid craft");
        self.remaining = self
            .remaining
            .checked_sub(u16::from(n))
            .context("excess output")?;
        Ok(self.output)
    }
    pub fn complete(&self) -> bool {
        self.remaining == 0 && self.owed == [0; 9]
    }
}

impl Inventory {
    pub(crate) fn is_workbench(id: i32) -> bool {
        static TABLE: LazyLock<i32> =
            LazyLock::new(|| Item::by_name("crafting_table").unwrap().block as i32);
        id == *TABLE
    }
    pub(super) fn recipe_packet() -> Packet {
        Packet(NETWORK.clone())
    }
    pub(super) fn evacuate(&mut self) -> Result<()> {
        for index in std::iter::once(CURSOR).chain(GRID..PERSONAL) {
            let stack = self.slots[index].clone();
            if stack.count == 0 {
                continue;
            }
            let (_, added) = self.collect_stack(&stack).map_err(anyhow::Error::msg)?;
            if added > 0 {
                self.slots[index].remove(added as u8)?;
            }
        }
        Ok(())
    }
    pub(super) fn table(&self) -> Option<crate::bedrock::Pos> {
        match self.open {
            Some(Window::Workbench(pos)) => Some(pos),
            _ => None,
        }
    }
    pub(crate) fn open_main(&mut self, actor: u32, out: &mut Vec<Packet>) -> Result<()> {
        self.request_window(Window::Main, actor, out)
    }
    pub(crate) fn open_workbench(
        &mut self,
        pos: crate::bedrock::Pos,
        actor: u32,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        self.request_window(Window::Workbench(pos), actor, out)
    }
    pub(super) fn request_window(
        &mut self,
        next: Window,
        actor: u32,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        if self.open == Some(next) {
            return Ok(());
        }
        if let Some(current) = self.open {
            self.close_inventory(actor, out)?;
            out.push(self.begin_close(current));
        }
        // Bedrock can discard an open sent before it acknowledges the old close.
        if self.closing.is_some() {
            self.deferred = Some(next);
            return Ok(());
        }
        if !matches!(next, Window::Main) {
            self.close_inventory(actor, out)?;
        }
        self.window = ((self.window + 1) % 100).max(1);
        self.open = Some(next);
        let mut packet = Packet::new(0x2e);
        packet.raw(&[self.window, next.kind()]);
        match next {
            Window::Boat(id) => {
                packet.raw(&[0, 0, 0]);
                packet.ulong(u64::from(id) << 1);
            }
            Window::Main => {
                packet.raw(&[0, 0, 0]);
                packet.ulong(u64::from(actor) << 1); // signed actor unique ID
            }
            Window::Workbench(pos)
            | Window::Station(pos, _)
            | Window::Double(pos, _)
            | Window::Storage(pos, _) => {
                for coord in pos {
                    packet.int(coord);
                }
                packet.int(-1);
            }
        }
        out.push(packet);
        if self.slots[GRID..PERSONAL].iter().any(|s| s.count > 0) {
            self.grid_packets(out);
        }
        Ok(())
    }
    pub(super) fn begin_close(&mut self, current: Window) -> Packet {
        self.closing = Some(current.kind());
        let mut close = Packet::new(0x2f);
        close.raw(&[self.window, current.kind(), 1]);
        close
    }
    pub(crate) fn acknowledge_close(
        &mut self,
        actor: u32,
        id: u8,
        kind: u8,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        // 255 means the client rejected the most recent window.
        let active = self.open.map(Window::kind).or(self.closing);
        let id = if active.is_some() && id == 255 {
            self.window
        } else {
            id
        };
        let matches = active.is_some() && id == self.window;
        if (matches && self.open.is_some()) || (active.is_none() && matches!(id, 0 | 255)) {
            self.close_inventory(actor, out)?;
        }
        let mut ack = Packet::new(0x2f);
        ack.raw(&[id, active.unwrap_or(kind), 0]);
        out.push(ack);
        if matches && self.closing.take().is_some() {
            if let Some(next) = self.deferred.take() {
                self.request_window(next, actor, out)?;
            }
        }
        Ok(())
    }
    pub(crate) fn close_inventory(&mut self, actor: u32, out: &mut Vec<Packet>) -> Result<()> {
        self.forget_container();
        self.open = None;
        if self.slots[CURSOR].count != 0 || self.slots[GRID..PERSONAL].iter().any(|s| s.count != 0)
        {
            let mut next = self.clone();
            next.evacuate()?;
            *self = next;
            self.sync(actor, out);
        }
        Ok(())
    }
    pub(super) fn grid_packets(&self, out: &mut Vec<Packet>) {
        for index in GRID..GRID + self.grid_layout().1 {
            out.push(self.slot_packet(index));
        }
    }
}

impl crate::bedrock::Slot {
    // Check both on ticks and immediately before stack requests. A player
    // cannot keep the larger grid after moving away or removing its block.
    pub(crate) fn validate_workbench(&mut self, terrain: &crate::bedrock::Terrain) {
        let Some(window) = self.inventory.open else {
            return;
        };
        let (pos, valid) = match window {
            Window::Workbench(p) => (p, Inventory::is_workbench(terrain.get(p))),
            Window::Station(p, s) => (p, Station::at(terrain.get(p)) == Some(s)),
            _ => return,
        };
        if !self.dead
            && self.mode != crate::config::GameMode::Spectator
            && self.pose.reaches(pos, 8.)
            && valid
        {
            return;
        }
        let inv = std::sync::Arc::make_mut(&mut self.inventory);
        inv.open = None;
        let mut next = inv.clone();
        if next.evacuate().is_ok() {
            *inv = next;
        }
        self.inventory_dirty = true;
        let close = inv.begin_close(window);
        let _ = self.inbox.lock().unwrap().deliver(close, false);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Change;
    use super::*;
    use crate::bedrock::inventory::{Action, Request, Slot};

    fn slot(container: u8, slot: u8, expected: i32) -> Slot {
        Slot {
            container,
            slot,
            expected,
        }
    }
    fn give(inv: &mut Inventory, args: &str) {
        inv.apply_command(Change::parse("give", args).unwrap())
            .unwrap();
    }
    fn recipe(inputs: &[&str], result: &str) -> u32 {
        let item = Item::by_name(result).unwrap();
        RECIPES
            .iter()
            .position(|r| r.inputs == inputs && r.output == item)
            .unwrap() as u32
            + 1
    }
    fn output(count: u8) -> Action {
        Action::Transfer(count, slot(60, 50, -1), slot(59, 0, 0))
    }
    #[test]
    fn manual_grid_mixed_planks_and_atomic_failure() -> Result<()> {
        let mut inv = Inventory::default();
        give(&mut inv, "oak_planks 2");
        give(&mut inv, "birch_planks 2");
        let id = recipe(&["#minecraft:planks"; 2], "stick");
        let move_to =
            |src, dst| Action::Transfer(2, slot(12, src, 1 + i32::from(src)), slot(13, dst, 0));
        inv.apply(
            &Request {
                id: -1,
                actions: vec![move_to(0, 29), move_to(1, 31)],
            },
            false,
        )?;
        let request = |a, b, n| Request {
            id: -3,
            actions: vec![
                Action::Craft(id, 2, false),
                Action::Consume(a, slot(13, 29, -1)),
                Action::Consume(b, slot(13, 31, -1)),
                output(n),
            ],
        };
        let before = inv.slots.clone();
        for bad in [
            request(1, 2, 8),
            request(2, 2, 9),
            request(2, 2, 7),
            request(3, 1, 8),
        ] {
            assert!(inv.apply(&bad, false).is_err());
            assert_eq!(inv.slots, before);
        }
        inv.slots.swap(GRID + 1, GRID + 2);
        assert!(Craft::begin(id, 1, false, &inv.slots, None).is_err());
        inv.slots.swap(GRID + 1, GRID + 2);
        inv.apply(&request(2, 2, 8), false)?;
        assert_eq!(inv.slots[CURSOR].count, 8);
        assert_eq!(inv.slots[CURSOR].item, Item::by_name("stick").unwrap());
        assert!(inv.slots[GRID..].iter().all(|s| s.count == 0));
        assert!(inv.apply(&request(2, 2, 8), false).is_err());
        Ok(())
    }
    #[test]
    fn auto_recipe_must_consume_the_registered_ingredients() -> Result<()> {
        let mut inv = Inventory::default();
        give(&mut inv, "paper 4");
        give(&mut inv, "leather 1");
        let id = recipe(
            &[
                "minecraft:paper",
                "minecraft:paper",
                "minecraft:paper",
                "minecraft:leather",
            ],
            "book",
        );
        let forged = Request {
            id: -1,
            actions: vec![
                Action::Craft(id, 1, true),
                Action::Consume(4, slot(12, 0, 1)),
                output(1),
            ],
        };
        assert!(inv.apply(&forged, false).is_err());
        assert_eq!(inv.hand().stack.count, 4);
        let mut packet = Packet::default();
        packet.int(-1);
        packet.uint(4);
        packet.raw(&[11, 13]);
        packet.uint(id);
        packet.raw(&[1, 1, 1, 1]);
        packet.string("minecraft:paper");
        packet.int(32767);
        packet.raw(&[3, 0]);
        for (n, number, expected) in [(3, 0, 1i32), (1, 1, 2)] {
            packet.raw(&[5, 5, n, 12, 0, number]);
            packet.raw(&expected.to_le_bytes());
        }
        packet.raw(&[
            0, 0, 1, 60, 0, 50, 255, 255, 255, 255, 59, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        let mut reader = Reader(&packet.0);
        let req = Request::read(&mut reader)?;
        reader.end()?;
        inv.apply(&req, false)?;
        assert_eq!(inv.hand().stack.count, 1);
        assert_eq!(inv.slots[1].count, 0);
        assert_eq!(inv.slots[CURSOR].item, Item::by_name("book").unwrap());
        Ok(())
    }
    #[test]
    fn overflow_survives_save_and_close() -> Result<()> {
        let mut inv = Inventory::default();
        give(&mut inv, "oak_log 2");
        inv.apply(
            &Request {
                id: -1,
                actions: vec![
                    Action::Transfer(1, slot(12, 0, 1), slot(13, 28, 0)),
                    Action::Transfer(1, slot(12, 0, 1), slot(59, 0, 0)),
                ],
            },
            false,
        )?;
        give(&mut inv, "dirt 32767");
        let (selected, stacks, off) = inv.save()?;
        let mut loaded = Inventory::restore(selected, stacks, off)?;
        assert_eq!(loaded.slots[GRID].count, 1);
        assert_eq!(loaded.slots[CURSOR].count, 1);
        loaded
            .apply_command(Change::parse("clear", "dirt 64").unwrap())
            .unwrap();
        loaded.close_inventory(1, &mut vec![])?;
        assert_eq!(loaded.hand().stack.count, 2);
        assert_eq!(loaded.slots[GRID].count, 0);
        assert_eq!(loaded.slots[CURSOR].count, 0);
        Ok(())
    }
    #[test]
    fn registry_matches_every_recipe() -> Result<()> {
        assert_eq!(RECIPES.len(), 2259 + 385 + 12);
        for r in RECIPES.iter() {
            for name in &r.inputs {
                assert!(
                    name.is_empty() || name.starts_with('#') || Item::by_name(name).is_some(),
                    "{name}"
                );
            }
            assert!(r.count <= r.output.limit());
        }
        let mut r = Reader(&NETWORK);
        assert_eq!(r.uint()?, 0x34);
        let mut ids = vec![];
        for shaped in [true, false] {
            for _ in 0..r.uint()? {
                assert_eq!(r.string()?.len(), 36);
                let cells = if shaped { r.int()? * r.int()? } else { 0 };
                let n = r.uint()?;
                if shaped {
                    assert_eq!(cells, n as i32);
                }
                for _ in 0..n {
                    let occupied = r.flag()?;
                    if occupied {
                        assert!(matches!(r.string()?, "item_tag" | "name"));
                        assert!(r.string()?.starts_with("minecraft:"));
                    }
                    assert_eq!(r.int()?, 32767);
                    assert_eq!(r.int()?, i32::from(occupied));
                }
                assert_eq!(r.uint()?, 1);
                let item = r.int()?;
                let count = r.take(2)?;
                assert_eq!(r.uint()?, 0);
                let block = r.int()?;
                assert_eq!(r.bytes()?, [0; 10]);
                r.take(16)?;
                let station = r.string()?;
                assert_eq!(r.int()?, 50);
                if shaped {
                    assert!(r.flag()?);
                }
                assert_eq!(r.take(3)?, [1, 2, 0]);
                let id = r.uint()?;
                ids.push(id);
                let recipe = &RECIPES[(id - 1) as usize];
                assert_eq!(
                    station,
                    if id > 2259 {
                        "stonecutter"
                    } else {
                        "crafting_table"
                    }
                );
                assert_eq!(recipe.output.id as i32, item);
                assert_eq!(recipe.output.block as i32, block);
                assert_eq!(count, [recipe.count, 0]);
            }
        }
        // The wire groups shaped recipes first, while IDs remain stable across catalog additions.
        assert_eq!(r.take(4)?, [0; 4]);
        assert_eq!(r.uint()?, 12);
        for expected in 2645..=2656 {
            let recipe = &RECIPES[expected - 1];
            assert_eq!(r.string()?.len(), 36);
            for i in [2, 0, 1] {
                assert!(r.flag()?);
                assert_eq!(r.string()?, "name");
                assert_eq!(r.string()?, recipe.inputs[i]);
                assert_eq!((r.int()?, r.int()?), (32767, 1));
            }
            assert_eq!(r.int()?, recipe.output.id as i32);
            assert_eq!(r.take(3)?, [1, 0, 0]);
            assert_eq!(r.int()?, 0);
            assert_eq!(r.bytes()?, [0; 10]);
            assert_eq!(r.string()?, "smithing_table");
            let id = r.uint()?;
            assert_eq!(id as usize, expected);
            ids.push(id);
        }
        ids.sort_unstable();
        assert_eq!(ids, (1..=RECIPES.len() as u32).collect::<Vec<_>>());
        assert_eq!(r.take(4)?, [0; 4]);
        assert!(r.flag()?);
        r.end()
    }
    #[test]
    fn three_by_three_requires_live_workbench_and_close_returns_items() -> Result<()> {
        use crate::bedrock::{world::AIR, Game, Player};
        use std::sync::Arc;
        let game = Game::new(&crate::config::Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Crafter".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut players = game.players.lock().unwrap();
        let p = players.get_mut(&player.uuid).unwrap();
        p.active = true;
        let pos = [2, 4, 0];
        let block = Item::by_name("crafting_table").unwrap().block as i32;
        assert!(game.terrain.change(pos, AIR, block));
        let recipe = recipe(
            &["minecraft:diamond", "minecraft:diamond", "minecraft:stick"],
            "diamond_sword",
        );
        let inv = Arc::make_mut(&mut p.inventory);
        give(inv, "diamond 2");
        give(inv, "stick 1");
        let craft = || Request {
            id: -1,
            actions: vec![
                Action::Craft(recipe, 1, true),
                Action::Consume(2, slot(12, 0, 1)),
                Action::Consume(1, slot(12, 1, 2)),
                output(1),
            ],
        };
        assert!(inv.apply(&craft(), false).is_err());
        inv.open_workbench(pos, 1, &mut vec![])?;
        let old = inv.window;
        p.validate_workbench(&game.terrain);
        assert!(p.inventory.table().is_some());
        p.pose.position[0] = 25.;
        p.validate_workbench(&game.terrain);
        assert!(p.inventory.table().is_none());
        p.pose.position[0] = 0.5;
        let inv = Arc::make_mut(&mut p.inventory);
        inv.open_workbench(pos, 1, &mut vec![])?;
        inv.acknowledge_close(1, old, 1, &mut vec![])?;
        assert_eq!(inv.table(), Some(pos));
        inv.apply(&craft(), false)?;
        let sword = Item::by_name("diamond_sword").unwrap();
        assert_eq!(inv.slots[CURSOR].item, sword);
        assert!(game.terrain.change(pos, block, AIR));
        p.validate_workbench(&game.terrain);
        assert!(p.inventory.table().is_none());
        assert_eq!(p.inventory.hand().stack.item, sword);
        assert_eq!(p.inventory.slots[CURSOR].count, 0);
        Ok(())
    }

    #[test]
    fn mirrored_axe_shape_and_grid_limits() -> Result<()> {
        let id = recipe(
            &[
                "#minecraft:planks",
                "#minecraft:planks",
                "#minecraft:planks",
                "minecraft:stick",
                "",
                "minecraft:stick",
            ],
            "wooden_axe",
        );
        let mut inv = Inventory::default();
        give(&mut inv, "oak_planks 3");
        give(&mut inv, "stick 2");
        assert!(slot(13, 40, 0).index(false, None).is_err());
        assert!(slot(13, 28, 0).index(true, None).is_err());
        inv.open_workbench([0; 3], 1, &mut vec![])?;
        let mut moves = vec![];
        for i in [1, 2, 5, 4, 7] {
            let source = if [4, 7].contains(&i) { 1 } else { 0 };
            moves.push(Action::Transfer(
                1,
                slot(12, source, 1 + i32::from(source)),
                slot(13, 32 + i, 0),
            ));
        }
        inv.apply(
            &Request {
                id: -1,
                actions: moves,
            },
            false,
        )?;
        let mut actions = vec![Action::Craft(id, 1, false)];
        for i in [1, 2, 5, 4, 7] {
            actions.push(Action::Consume(1, slot(13, 32 + i, -1)));
        }
        actions.push(output(1));
        inv.apply(&Request { id: -3, actions }, false)?;
        assert_eq!(inv.slots[CURSOR].item, Item::by_name("wooden_axe").unwrap());
        assert_eq!(inv.slots[CURSOR].count, 1);
        Ok(())
    }

    fn deposit(inv: &mut Inventory, name: &str, ui: u8, n: u8) -> Result<Slot> {
        give(inv, &format!("{name} 1"));
        inv.apply(
            &Request {
                id: -3,
                actions: vec![Action::Transfer(
                    1,
                    slot(12, 0, inv.hand().stack.id),
                    slot(ui, n, 0),
                )],
            },
            false,
        )?;
        Ok(slot(ui, n, -3))
    }
    #[test]
    fn stonecutting_requires_station_and_exact_payment() -> Result<()> {
        let mut inv = Inventory::default();
        let id = RECIPES
            .iter()
            .position(|r| {
                r.station == Some(Station::Cutter)
                    && r.inputs == ["minecraft:stone"]
                    && r.output.identifier() == Some("normal_stone_slab")
            })
            .unwrap() as u32
            + 1;
        let mut out = vec![];
        assert!(Craft::begin(id, 1, true, &inv.slots, None).is_err());
        inv.open_station([1, 4, 1], Station::Cutter, 1, &mut out)?;
        assert_eq!(out[0].0[2], 29);
        let source = deposit(&mut inv, "stone", 53, 3)?;
        let request = |n| Request {
            id: -5,
            actions: vec![
                Action::Craft(id, 1, false),
                Action::Consume(1, source),
                output(n),
            ],
        };
        assert!(inv.apply(&request(3), false).is_err());
        assert_eq!(inv.slots[GRID].count, 1);
        inv.apply(&request(2), false)?;
        assert_eq!(inv.slots[CURSOR].count, 2);
        assert!(inv.apply(&request(2), false).is_err());
        inv.close_inventory(1, &mut out)?;
        assert_eq!(
            inv.hand().stack.item.identifier(),
            Some("normal_stone_slab")
        );
        Ok(())
    }
    #[test]
    fn smithing_consumes_template_and_retains_tool_data() -> Result<()> {
        let mut inv = Inventory::default();
        inv.open_station([1, 4, 1], Station::Smith, 1, &mut vec![])?;
        let gear = deposit(&mut inv, "diamond_pickaxe", 3, 51)?;
        inv.slots[GRID].item.damage = 77;
        inv.slots[GRID].item.levels[super::super::enchant::parse("efficiency", None).unwrap().0] =
            4;
        let material = deposit(&mut inv, "netherite_ingot", 4, 52)?;
        let template = deposit(&mut inv, "netherite_upgrade_smithing_template", 61, 53)?;
        let id = recipe(
            &[
                "minecraft:diamond_pickaxe",
                "minecraft:netherite_ingot",
                "minecraft:netherite_upgrade_smithing_template",
            ],
            "netherite_pickaxe",
        );
        let mut req = Request {
            id: -7,
            actions: vec![
                Action::Craft(id, 1, false),
                Action::Consume(1, gear),
                Action::Consume(1, material),
                output(1),
            ],
        };
        assert!(inv.apply(&req, false).is_err());
        req.actions.insert(3, Action::Consume(1, template));
        inv.apply(&req, false)?;
        let result = inv.slots[CURSOR].item;
        assert_eq!(result.identifier(), Some("netherite_pickaxe"));
        assert_eq!(result.damage, 77);
        assert_eq!(result.level("efficiency"), 4);
        assert!(inv.slots[GRID..PERSONAL].iter().all(|s| s.count == 0));
        Ok(())
    }
    #[test]
    fn grindstone_pays_only_after_output_and_keeps_curse() -> Result<()> {
        let mut inv = Inventory::default();
        inv.open_station([1, 4, 1], Station::Grind, 1, &mut vec![])?;
        let a = deposit(&mut inv, "iron_sword", 50, 16)?;
        deposit(&mut inv, "iron_sword", 51, 17)?;
        for name in ["vanishing", "sharpness"] {
            inv.slots[GRID].item.levels[super::super::enchant::parse(name, None).unwrap().0] = 1;
        }
        inv.slots[GRID].item.damage = 200;
        inv.slots[GRID + 1].item.damage = 200;
        let mut req = Request {
            id: -7,
            actions: vec![Action::Grind, Action::Consume(1, a)],
        };
        assert!(inv.stage(&req, false, 0).is_err());
        req.actions.push(output(1));
        assert_eq!(inv.stage(&req, false, 0)?.2, 1);
        assert!(inv.stage(&req, false, 0).is_err());
        let result = inv.slots[CURSOR].item;
        assert_eq!(result.level("vanishing"), 1);
        assert_eq!(result.level("sharpness"), 0);
        assert!(result.damage > 0 && result.damage < 150);
        Ok(())
    }
}
