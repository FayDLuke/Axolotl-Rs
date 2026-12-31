//! CraftingDataPacket and atomic personal and workbench crafting for protocol 2259.
use super::{
    Change, Inventory, Item, Packet, Reader, Stack, Window, CURSOR, GRID, MAIN, PERSONAL, SIZE,
};
use anyhow::{ensure, Context, Result};
use std::sync::LazyLock;

pub(super) static MATERIALS: LazyLock<Vec<i16>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../protocol/2259/materials.json")).unwrap()
});

struct Recipe {
    width: usize,
    inputs: Vec<&'static str>,
    output: Item,
    count: u8,
}
static RECIPES: LazyLock<Vec<Recipe>> = LazyLock::new(|| {
    type Record = (usize, Vec<&'static str>, &'static str, u32, u8);
    let data: Vec<Record> =
        serde_json::from_str(include_str!("../../../protocol/2259/recipes.json")).unwrap();
    data.into_iter()
        .map(|(width, inputs, name, block, count)| {
            let output = if block == 0 {
                Item::by_name(name).unwrap()
            } else {
                Item::by_block(block as i32).unwrap().0
            };
            assert!((1..=output.limit()).contains(&count));
            Recipe {
                width,
                inputs,
                output,
                count,
            }
        })
        .collect()
});

static NETWORK: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut p = Packet::new(0x34);
    for shaped in [true, false] {
        let list = RECIPES
            .iter()
            .enumerate()
            .filter(|(_, r)| (r.width != 0) == shaped);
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
            p.int(i32::from(recipe.output.id));
            p.raw(&[recipe.count, 0, 0]);
            p.int(recipe.output.block as i32);
            p.bytes(&[0; 10]);
            p.raw(&[0; 16]);
            p.string("crafting_table");
            p.int(50);
            if shaped {
                p.raw(&[1]);
            }
            p.raw(&[1, 2, 0]); // optional, always unlocked, no unlocking ingredients
            p.uint(id);
        }
    }
    p.raw(&[0; 9]); // remaining recipe lists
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

fn matches(input: &str, item: Item) -> bool {
    match input {
        "" => item.id == 0,
        "#minecraft:planks" => {
            Item::by_block(item.block as i32).is_some_and(|(_, name)| name.ends_with("_planks"))
        }
        "#minecraft:stone_tool_materials" => {
            Item::by_block(item.block as i32).is_some_and(|(_, name)| {
                matches!(name, "cobblestone" | "blackstone" | "cobbled_deepslate")
            })
        }
        "#minecraft:coals" => matches!(
            item.equipment_name(),
            Some("minecraft:coal" | "minecraft:charcoal")
        ),
        name => Item::by_name(name).is_some_and(|i| i.id == item.id),
    }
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
        table: bool,
    ) -> Result<Self> {
        ensure!(id > 0 && reps > 0, "invalid craft");
        let recipe = RECIPES.get((id - 1) as usize).context("unknown recipe")?;
        let side = if table { 3 } else { 2 };
        ensure!(
            recipe.width <= side
                && recipe.inputs.len() <= side * side
                && (recipe.width == 0 || recipe.inputs.len() / recipe.width <= side),
            "requires a workbench"
        );
        let cells = if auto {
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
        Ok(Self {
            recipe,
            cells,
            owed,
            remaining: u16::from(reps) * u16::from(recipe.count),
        })
    }
    pub fn consume(&mut self, index: usize, item: Item, mut count: u8) -> Result<()> {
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
        Ok(self.recipe.output)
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
            let stack = self.slots[index];
            if stack.count == 0 {
                continue;
            }
            let (_, added) = self
                .apply_command(Change::Give(stack.item, u16::from(stack.count)))
                .map_err(anyhow::Error::msg)?;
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
            Window::Main => {
                packet.raw(&[0, 0, 0]);
                packet.ulong(u64::from(actor) << 1); // signed actor unique ID
            }
            Window::Workbench(pos) | Window::Storage(pos, _) => {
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
        for index in GRID..GRID + if self.table().is_some() { 9 } else { 4 } {
            out.push(self.slot_packet(index));
        }
    }
}

impl crate::bedrock::Slot {
    // Check both on ticks and immediately before stack requests. A player
    // cannot keep the larger grid after moving away or removing its block.
    pub(crate) fn validate_workbench(&mut self, terrain: &crate::bedrock::Terrain) {
        let Some(pos) = self.inventory.table() else {
            return;
        };
        if !self.dead
            && self.mode != crate::config::GameMode::Spectator
            && self.pose.reaches(pos, 8.)
            && Inventory::is_workbench(terrain.get(pos))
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
        let close = inv.begin_close(Window::Workbench(pos));
        let _ = self.inbox.lock().unwrap().deliver(close, false);
    }
}

#[cfg(test)]
mod tests {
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
        let before = inv.slots;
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
        assert!(Craft::begin(id, 1, false, &inv.slots, false).is_err());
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
        assert_eq!(RECIPES.len(), 760);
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
                assert_eq!(r.string()?, "crafting_table");
                assert_eq!(r.int()?, 50);
                if shaped {
                    assert!(r.flag()?);
                }
                assert_eq!(r.take(3)?, [1, 2, 0]);
                let id = r.uint()?;
                ids.push(id);
                let recipe = &RECIPES[(id - 1) as usize];
                assert_eq!(recipe.output.id as i32, item);
                assert_eq!(recipe.output.block as i32, block);
                assert_eq!(count, [recipe.count, 0]);
            }
        }
        assert_eq!(ids, (1..=RECIPES.len() as u32).collect::<Vec<_>>());
        assert_eq!(r.take(9)?, [0; 9]);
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
}
