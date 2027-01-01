//! Bedrock InventoryManager and transactional stack requests for supported items.
mod armor;
mod commands;
pub(super) mod containers;
use containers::{Container, Contents, CAPACITY};
mod crafting;
mod stations;
pub(super) use stations::Station;
mod enchant;
mod equipment;
mod pick;
mod potion;
mod vanilla;
pub(super) use commands::Change;
pub(super) use equipment::Kind;
mod storage;
use super::wire::{Packet, Reader};
use anyhow::{ensure, Context, Result};
use std::{collections::BTreeMap, sync::LazyLock};
pub(super) use storage::SavedStack;

const CREATIVE: &[u8] = include_bytes!("../../protocol/2259/creative.bin");
const MAIN: usize = 36;
const CURSOR: usize = MAIN;
const ARMOR: usize = CURSOR + 1;
const OFFHAND: usize = ARMOR + 4;
const GRID: usize = OFFHAND + 1;
// Slots after PERSONAL are a session-local view, never owned by the player.
const PERSONAL: usize = GRID + 9;
const SIZE: usize = PERSONAL + 2 * CAPACITY;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Item {
    pub(super) id: i16,
    pub(super) block: u32,
    pub(super) meta: u8,
    creative_extra: &'static [u8],
    damage: u16,
    levels: [u8; 24],
}

fn catalog() -> Result<Vec<Item>> {
    fn read(r: &mut Reader<'static>) -> Result<Item> {
        let id = i16::try_from(r.int()?)?;
        let _count = r.take(2)?;
        let meta = u8::try_from(r.uint()?)?;
        let block = u32::try_from(r.int()?)?;
        let extra = r.bytes()?;
        let item = Item {
            id,
            creative_extra: if extra.starts_with(&[0xff, 0xff, 1]) {
                extra
            } else {
                &[]
            },
            meta,
            block,
            ..Item::default()
        };
        Ok(item)
    }
    let mut r = Reader(CREATIVE);
    let groups = r.uint()?;
    for _ in 0..groups {
        r.byte()?;
        r.string()?;
        read(&mut r)?;
    }
    let mut all = Vec::new();
    for i in 0..r.uint()? {
        ensure!(r.uint()? == i, "unexpected creative ID");
        let item = read(&mut r)?;
        ensure!(item.id != 0 && r.uint()? < groups, "invalid creative item");
        all.push(item);
    }
    r.end()?;
    Ok(all)
}
static CATALOG: LazyLock<Vec<Item>> =
    LazyLock::new(|| catalog().expect("invalid embedded creative catalog"));

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Stack {
    pub(super) item: Item,
    pub(super) count: u8,
    id: i32,
    request: i32,
    pub(super) packed: Option<std::sync::Arc<Contents>>,
}
impl Stack {
    pub(super) fn loose(item: Item, count: u8) -> Self {
        Self {
            item,
            count,
            id: 1,
            request: 0,
            packed: None,
        } // ItemStackWrapper::legacy
    }
    fn into_drop(self) -> Self {
        Self {
            id: 1,
            request: 0,
            ..self
        }
    }

    pub fn write(&self, p: &mut Packet) {
        p.raw(&self.item.id.to_le_bytes());
        p.raw(&u16::from(self.count).to_le_bytes());
        p.uint(u32::from(self.item.meta));
        p.raw(&[(self.id != 0) as u8]);
        if self.id != 0 {
            p.int(self.id)
        }
        p.uint(self.item.block);
        if self.count == 0 {
            p.bytes(&[]);
        } else {
            self.item.write_extra(p, self.packed.as_deref());
        }
    }
    fn remove(&mut self, count: u8) -> Result<Self> {
        ensure!(count > 0 && count <= self.count, "insufficient items");
        if self.count == count {
            return Ok(std::mem::take(self).into_drop());
        }
        ensure!(self.packed.is_none(), "cannot split a filled shulker");
        self.count -= count;
        Ok(Self::loose(self.item, count))
    }
    fn add(&mut self, stack: Self) -> Result<()> {
        ensure!(
            stack.count > 0 && stack.count <= stack.item.limit().saturating_sub(self.count),
            "stack exceeds capacity"
        );
        ensure!(
            self.count == 0
                || (self.item == stack.item && self.packed.is_none() && stack.packed.is_none()),
            "cannot merge unlike items"
        );
        self.item = stack.item;
        self.count += stack.count;
        self.packed = stack.packed;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Hand {
    pub(super) slot: u8,
    pub stack: Stack,
}
impl Hand {
    pub fn placement(&self, slot: i32, item: i16) -> Option<i32> {
        (self.slot as i32 == slot
            && self.stack.count != 0
            && self.stack.item.block != 0
            && self.stack.item.id == item)
            .then_some(self.stack.item.block as i32)
    }
    pub fn equipment(&self, actor: u32) -> Packet {
        let mut p = Packet::new(0x1f);
        p.uint(actor);
        self.stack.write(&mut p);
        p.raw(&[self.slot, self.slot, 0]);
        p
    }
}

#[derive(Clone, Copy)]
struct Slot {
    container: u8,
    slot: u8,
    expected: i32,
}
impl Slot {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let container = r.byte()?;
        ensure!(r.byte()? == 0, "dynamic container not open");
        Ok(Self {
            container,
            slot: r.byte()?,
            expected: i32::from_le_bytes(r.take(4)?.try_into()?),
        })
    }
    fn index(self, table: bool, container: Option<Container>) -> Result<usize> {
        match (self.container, self.slot) {
            (12 | 29, 0..=35) | (28, 0..=8) => Ok(self.slot as usize),
            (59, 0) => Ok(CURSOR),
            (ui, slot) if container.is_some_and(|kind| kind.slot(ui, slot)) => {
                Ok(PERSONAL + self.slot as usize)
            }
            (13, _) if container.is_some() => anyhow::bail!("crafting grid not open"),
            (13, 32..=40) if table => Ok(GRID + self.slot as usize - 32),
            (13, 28..=31) if !table => Ok(GRID + self.slot as usize - 28),
            (6, 0..=3) => Ok(ARMOR + self.slot as usize),
            // The Bedrock client sometimes sends a different offhand slot.
            (34, _) => Ok(OFFHAND),
            _ => anyhow::bail!("slot not open"),
        }
    }
}

enum Action {
    Create(u32),
    Craft(u32, u8, bool),
    Grind,
    Consume(u8, Slot),
    Result(u8),
    Prediction,
    Transfer(u8, Slot, Slot),
    Swap(Slot, Slot),
    Destroy(u8, Slot),
    Drop(u8, Slot),
    Unsupported,
}
pub(super) struct Request {
    id: i32,
    actions: Vec<Action>,
}
impl Request {
    pub(super) fn read_batch(r: &mut Reader<'_>) -> Result<Vec<Self>> {
        let count = r.uint()?;
        ensure!(count <= 80, "too many inventory requests");
        let requests = (0..count)
            .map(|_| Self::read(r))
            .collect::<Result<Vec<_>>>()?;
        r.end()?;
        Ok(requests)
    }
    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let id = r.int()?;
        let count = r.uint()?;
        ensure!((1..=100).contains(&count), "invalid action count");
        let mut actions = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let action = match (r.uint()?, r.byte()?) {
                (0, 0) | (1, 1) => Action::Transfer(r.byte()?, Slot::read(r)?, Slot::read(r)?),
                (2, 2) => Action::Swap(Slot::read(r)?, Slot::read(r)?),
                (3, 3) => {
                    let action = Action::Drop(r.byte()?, Slot::read(r)?);
                    r.flag()?;
                    action
                }
                (4, 4) => Action::Destroy(r.byte()?, Slot::read(r)?),
                (5, 5) => Action::Consume(r.byte()?, Slot::read(r)?),
                (6, 6) => Action::Result(r.byte()?),
                (10, 12) => Action::Craft(r.uint()?, r.byte()?, false),
                (11, 13) => {
                    let action = Action::Craft(r.uint()?, r.byte()?, true);
                    crafting::predictions(r, false)?;
                    action
                }
                (14, 16) => {
                    r.take(4)?; // The grindstone recipe and XP are computed by the server.
                    ensure!(r.byte()? == 1, "invalid grindstone count");
                    r.int()?;
                    Action::Grind
                }
                (18, 20) => {
                    crafting::predictions(r, true)?;
                    Action::Prediction
                }
                (9, 11) => {
                    r.int()?;
                    r.int()?;
                    r.take(4)?;
                    Action::Unsupported
                }
                (12, 14) => {
                    let index = r.uint()?;
                    r.byte()?;
                    Action::Create(index)
                }
                _ => anyhow::bail!("unsupported stack action"),
            };
            actions.push(action);
        }
        let filters = r.uint()?;
        ensure!(filters <= 100, "too many filters");
        for _ in 0..filters {
            ensure!(r.string()?.chars().count() <= 1000, "long filter")
        }
        r.take(4)?;
        Ok(Self { id, actions })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Window {
    Main,
    Workbench(super::Pos),
    Station(super::Pos, Station),
    Storage(super::Pos, Container),
    Double(super::Pos, super::Pos),
    Boat(u32),
}

impl Window {
    fn kind(self) -> u8 {
        match self {
            Self::Main => 255, // WindowTypes::INVENTORY (-1 on the wire)
            Self::Workbench(_) => 1,
            Self::Station(_, s) => s.window(),
            Self::Storage(_, kind) => kind.window(),
            Self::Double(..) | Self::Boat(_) => 0,
        }
    }
}

#[derive(Clone)]
pub struct Inventory {
    slots: [Stack; SIZE],
    ender: std::sync::Arc<Contents>,
    viewed: Option<std::sync::Arc<Contents>>,
    second: Option<std::sync::Arc<Contents>>,
    selected: u8,
    next_id: i32,
    open: Option<Window>,
    closing: Option<u8>,
    deferred: Option<Window>,
    window: u8,
}
impl Default for Inventory {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| Stack::default()),
            ender: Default::default(),
            viewed: None,
            second: None,
            selected: 0,
            next_id: 1,
            open: None,
            closing: None,
            deferred: None,
            window: 1,
        }
    }
}
type Changes = BTreeMap<u8, BTreeMap<u8, usize>>;
impl Inventory {
    pub(super) fn take_arrow(&mut self, infinity: bool) -> bool {
        let Some(i) = std::iter::once(OFFHAND).chain(0..MAIN).find(|&i| {
            let s = &self.slots[i];
            s.count > 0 && s.item.identifier() == Some("arrow") && s.item.meta == 0
        }) else {
            return false;
        };
        if !infinity {
            self.slots[i].remove(1).unwrap();
            self.slots[i].request = 0;
        }
        true
    }
    // Call only after placement succeeds, while holding the same player lock
    // used to validate the selected slot.
    pub(super) fn consume_held(&mut self) {
        let stack = &mut self.slots[self.selected as usize];
        stack
            .remove(1)
            .expect("validated placement requires a held item");
        stack.request = 0;
    }
    pub(super) fn eat(&mut self, residue: Option<Item>) -> bool {
        self.consume_held();
        if let Some(item) = residue {
            if self.hand().stack.count == 0 {
                let Some(next) = self.next_id.checked_add(1) else {
                    return false;
                };
                self.slots[self.selected as usize] = Stack {
                    item,
                    id: self.next_id,
                    count: 1,
                    request: 0,
                    packed: None,
                };
                self.next_id = next;
            } else if !matches!(self.apply_command(Change::Give(item, 1)), Ok((_, 1))) {
                return false;
            }
        }
        true
    }
    pub(super) fn take_on_death(&mut self) -> Vec<Stack> {
        self.forget_container();
        self.open = None;
        self.closing = None;
        self.deferred = None;
        self.selected = 0;
        // Empty the cursor as well and keep next_id monotonic across respawns.
        self.slots[..PERSONAL]
            .iter_mut()
            .filter(|s| s.count != 0)
            .map(|s| std::mem::take(s).into_drop())
            .filter(|s| s.item.level("vanishing") == 0)
            .collect()
    }

    pub fn hand(&self) -> Hand {
        Hand {
            slot: self.selected,
            stack: self.slots[self.selected as usize].clone(),
        }
    }
    fn contents(&self, window: u8, count: usize) -> Packet {
        let mut p = Packet::new(0x31);
        p.uint(window as u32);
        p.uint(count as u32);
        let first = match window {
            119 => OFFHAND,
            120 => ARMOR,
            1..=100 => PERSONAL,
            _ => 0,
        };
        for slot in &self.slots[first..first + count] {
            slot.write(&mut p);
        }
        p.raw(&[0, 0]);
        Stack::default().write(&mut p);
        p
    }
    pub fn initial(&self, actor: u32, out: &mut Vec<Packet>) {
        for (window, count) in [(0, MAIN), (119, 1), (120, 4)] {
            out.push(self.contents(window, count))
        }
        out.push(self.hand().equipment(actor));
        if self.slots[CURSOR].count > 0 {
            out.push(self.slot_packet(CURSOR));
        }
        if self.slots[GRID..PERSONAL].iter().any(|s| s.count > 0) {
            self.grid_packets(out);
        }
        out.push(Self::recipe_packet());
        out.push(Self::creative_catalog());
    }
    pub fn creative_catalog() -> Packet {
        let mut creative = Packet::new(0x91);
        creative.raw(CREATIVE);
        creative
    }
    pub fn select(&mut self, actor: u32, r: &mut Reader<'_>, out: &mut Vec<Packet>) -> Result<()> {
        ensure!(r.uint()? == actor, "wrong actor");
        // Only the slot is client-selected. Never replace the authoritative stack
        // with the client-supplied item wrapper.
        r.take(4)?;
        r.uint()?;
        if r.byte()? != 0 {
            r.int()?;
        }
        r.uint()?;
        r.bytes()?;
        let _inventory_slot = r.byte()?;
        let selected = r.byte()?;
        let window = r.byte()?;
        r.end()?;
        if window == 0 {
            if selected < 9 {
                self.selected = selected
            } else {
                out.push(self.hand().equipment(actor))
            }
        }
        Ok(())
    }
    #[cfg(test)]
    fn apply(&mut self, req: &Request, creative: bool) -> Result<Changes> {
        Ok(self.stage(req, creative, 0)?.0)
    }
    fn stage(
        &mut self,
        req: &Request,
        creative: bool,
        capacity: usize,
    ) -> Result<(Changes, Vec<Stack>, i32)> {
        let mut dropped = Vec::new();
        ensure!(req.id < 0 && req.id & 1 != 0, "invalid stack request ID");
        let container = if matches!(self.open, Some(Window::Boat(_))) {
            Some(Container::Chest)
        } else {
            self.container().map(|(_, kind)| kind)
        };
        ensure!(
            container.is_none() || self.viewed.is_some(),
            "stale container"
        );
        let mut staged = self.slots.clone();
        let mut updates = Changes::new();
        let mut changed = [false; SIZE];
        let mut check = |slot: Slot| -> Result<usize> {
            let index = if let Some(s) = self.station() {
                ensure!(slot.container != 13, "craft grid not open");
                if let Some(i) = s.input(slot.container, slot.slot) {
                    GRID + i
                } else {
                    slot.index(false, None)?
                }
            } else if self.second.is_some() && slot.container == 7 && slot.slot < 54 {
                PERSONAL + slot.slot as usize
            } else {
                slot.index(self.table().is_some(), container)?
            };
            let old = &self.slots[index];
            ensure!(
                old.id == slot.expected
                    || slot.expected < 0
                        && (old.request == slot.expected
                            || slot.expected == req.id && changed[index]),
                "stale stack"
            );
            updates
                .entry(slot.container)
                .or_default()
                .insert(slot.slot, index);
            changed[index] = true;
            Ok(index)
        };
        let mut created = None;
        let mut craft: Option<crafting::Craft> = None;
        let mut grind = None;
        for (ordinal, action) in req.actions.iter().enumerate() {
            if grind.is_some() {
                ensure!(
                    matches!(
                        action,
                        Action::Prediction
                            | Action::Consume(..)
                            | Action::Result(0)
                            | Action::Transfer(
                                _,
                                Slot {
                                    container: 60,
                                    slot: 50,
                                    ..
                                },
                                _
                            )
                    ),
                    "invalid grindstone action"
                );
            }
            match *action {
                Action::Craft(id, reps, auto)
                    if container.is_none() && craft.is_none() && created.is_none() =>
                {
                    craft = Some(crafting::Craft::begin(id, reps, auto, &staged, self.open)?);
                }
                Action::Grind if ordinal == 0 && self.station() == Some(Station::Grind) => {
                    let (output, xp) = stations::grind(&staged[GRID..GRID + 2])?;
                    for i in 0..2 {
                        if staged[GRID + i].count > 0 {
                            let index = check(Slot {
                                container: 50 + i as u8,
                                slot: 16 + i as u8,
                                expected: staged[GRID + i].id,
                            })?;
                            staged[index].remove(1)?;
                        }
                    }
                    created = Some(Stack::loose(output, 1));
                    grind = Some((xp, [false; 2]));
                }
                Action::Consume(n, source) if grind.is_some() => {
                    // PNX consumes these inputs server-side. Some clients also
                    // send predictions. Acknowledge each at most once.
                    let index = check(source)?;
                    ensure!(
                        n == 1 && (GRID..GRID + 2).contains(&index) && self.slots[index].count == 1,
                        "bad grindstone input"
                    );
                    let used = &mut grind.as_mut().unwrap().1[index - GRID];
                    ensure!(!*used, "duplicate consume");
                    *used = true;
                }
                Action::Consume(n, source) => {
                    let index = check(source)?;
                    ensure!(
                        staged[index].packed.is_none(),
                        "cannot craft with a filled shulker"
                    );
                    let item = staged[index].remove(n)?.item;
                    craft
                        .as_mut()
                        .context("no craft")?
                        .consume(index, item, n)?;
                }
                Action::Result(0) if craft.is_some() || grind.is_some() => {}
                Action::Prediction => {}
                Action::Create(index) if creative && craft.is_none() => {
                    let item = CATALOG
                        .get(index as usize)
                        .context("unknown creative index")?;
                    created = Some(Stack {
                        item: *item,
                        count: item.limit(),
                        ..Default::default()
                    });
                }
                Action::Transfer(count, source, dest) => {
                    let stack = if (source.container, source.slot) == (60, 50) {
                        if let Some(craft) = craft.as_mut() {
                            Stack::loose(craft.take(count)?, count)
                        } else {
                            created
                                .as_mut()
                                .context("empty creative output")?
                                .remove(count)?
                        }
                    } else {
                        staged[check(source)?].remove(count)?
                    };
                    staged[check(dest)?].add(stack)?;
                }
                Action::Swap(a, b) => staged.swap(check(a)?, check(b)?),
                Action::Drop(count, source) => {
                    ensure!(dropped.len() < capacity, "too many dropped items");
                    dropped.push(staged[check(source)?].remove(count)?);
                }
                Action::Destroy(count, source) if creative => {
                    staged[check(source)?].remove(count)?;
                }
                _ => anyhow::bail!("unavailable action"),
            }
        }
        ensure!(
            grind.is_none() || created.is_some_and(|s| s.count == 0),
            "unclaimed grindstone result"
        );
        ensure!(craft.is_none_or(|c| c.complete()), "incomplete craft");
        let mut next_id = self.next_id;
        for (index, slot) in staged.iter_mut().enumerate() {
            if !changed[index] {
                continue;
            }
            if (GRID..PERSONAL).contains(&index) && slot.count > 0 {
                if let Some(s) = self.station() {
                    ensure!(
                        slot.packed.is_none() && s.accepts(index - GRID, slot.item),
                        "invalid station input"
                    );
                }
            }
            if index >= PERSONAL && slot.count > 0 {
                let old = &self.slots[index];
                ensure!(
                    container.is_some_and(|kind| kind.accepts(index - PERSONAL, slot.item))
                        || (slot.item == old.item
                            && slot.count <= old.count
                            && slot.packed == old.packed),
                    "invalid container input"
                );
            }
            ensure!(slot.fits(index), "item in wrong equipment slot");
            slot.request = req.id;
            slot.id = if slot.count == 0 {
                0
            } else if self.slots[index].item == slot.item && self.slots[index].packed == slot.packed
            {
                self.slots[index].id
            } else {
                let id = next_id;
                next_id = next_id.checked_add(1).context("stack ID limit")?;
                id
            }
        }
        self.slots = staged;
        self.next_id = next_id;
        Ok((updates, dropped, grind.map_or(0, |v| v.0)))
    }
    fn response(
        &mut self,
        req: Request,
        creative: bool,
        p: &mut Packet,
        drops: &mut Vec<Stack>,
        capacity: usize,
    ) -> i32 {
        let Ok((changes, items, xp)) = self.stage(&req, creative, capacity - drops.len()) else {
            p.raw(&[1]);
            p.int(req.id);
            p.raw(&[0]);
            return 0;
        };
        drops.extend(items);
        p.raw(&[0]);
        p.int(req.id);
        p.raw(&[1]);
        p.uint(changes.len() as u32);
        for (container, slots) in changes {
            p.raw(&[container, 0]);
            p.uint(slots.len() as u32);
            for (number, index) in slots {
                let slot = &self.slots[index];
                p.raw(&[number, number, slot.count, 1]);
                p.int(slot.id);
                p.raw(&[0, 1, 0]); // name, filtered name
                p.int(i32::from(slot.item.damage));
            }
        }
        xp
    }
    pub fn batch(
        &mut self,
        requests: Vec<Request>,
        creative: bool,
        capacity: usize,
    ) -> (Packet, Vec<Stack>, i32) {
        let mut p = Packet::new(0x94);
        p.uint(requests.len() as u32);
        let mut drops = Vec::new();
        let mut xp = 0;
        for req in requests {
            xp += self.response(req, creative, &mut p, &mut drops, capacity);
        }
        (p, drops, xp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn slot(slot: u8, expected: i32) -> Slot {
        Slot {
            container: 12,
            slot,
            expected,
        }
    }
    fn create(count: u8) -> Request {
        let source = Slot {
            container: 60,
            slot: 50,
            expected: -1,
        };
        Request {
            id: -1,
            actions: vec![
                Action::Create(0),
                Action::Transfer(count, source, slot(0, 0)),
            ],
        }
    }
    #[test]
    fn creative_only_and_atomic_failure() -> Result<()> {
        assert_eq!(catalog()?.len(), 2256);
        let mut inv = Inventory::default();
        assert!(inv.apply(&create(64), false).is_err());
        assert!(inv.apply(&create(65), true).is_err());
        assert_eq!(inv.hand(), Hand::default());
        inv.apply(&create(64), true)?;
        let initial = inv.slots.clone();
        let request = Request {
            id: -3,
            actions: vec![
                Action::Transfer(10, slot(0, 1), slot(1, 0)),
                Action::Transfer(55, slot(0, -3), slot(2, 0)),
            ],
        };
        assert!(inv.apply(&request, true).is_err());
        assert_eq!(inv.slots, initial);
        assert_eq!(inv.next_id, 2);
        Ok(())
    }
    #[test]
    fn failed_drops_leave_stack_and_world_unchanged() -> Result<()> {
        let mut inv = Inventory::default();
        inv.apply(&create(5), true)?;
        for (counts, limit) in [(vec![4, 2], 2), (vec![2, 1], 1), (vec![1], 0)] {
            let req = Request {
                id: -3,
                actions: counts
                    .into_iter()
                    .map(|n| Action::Drop(n, slot(0, 1)))
                    .collect(),
            };
            let (packet, items, _) = inv.batch(vec![req], false, limit);
            assert_eq!(packet.0[3], 1);
            assert!(items.is_empty());
            assert_eq!(inv.hand().stack.count, 5);
        }
        Ok(())
    }
    #[test]
    fn split_swap_merge_destroy_and_stale_rejection() -> Result<()> {
        let mut inv = Inventory::default();
        inv.apply(&create(20), true)?;
        inv.apply(
            &Request {
                id: -3,
                actions: vec![Action::Transfer(5, slot(0, -1), slot(1, 0))],
            },
            false,
        )?;
        assert_eq!([inv.slots[0].count, inv.slots[1].count], [15, 5]);
        assert!(inv
            .apply(
                &Request {
                    id: -5,
                    actions: vec![Action::Transfer(5, slot(0, -1), slot(2, 0))]
                },
                false
            )
            .is_err());
        inv.apply(
            &Request {
                id: -7,
                actions: vec![Action::Swap(slot(1, 2), slot(2, 0))],
            },
            false,
        )?;
        inv.apply(
            &Request {
                id: -9,
                actions: vec![Action::Transfer(5, slot(2, -7), slot(0, 1))],
            },
            false,
        )?;
        assert_eq!(inv.slots[0].count, 20);
        let remove = Request {
            id: -11,
            actions: vec![Action::Destroy(20, slot(0, 1))],
        };
        assert!(inv.apply(&remove, false).is_err());
        inv.apply(&remove, true)?;
        assert_eq!(inv.slots[0].count, 0);
        assert_eq!(inv.slots[0].id, 0);
        Ok(())
    }
    #[test]
    fn stack_request_wire_and_hand_selection() -> Result<()> {
        let mut p = Packet::default();
        p.uint(1);
        p.int(-1);
        p.uint(2);
        p.raw(&[12, 14, 0, 1, 0, 0, 12, 60, 0, 50]);
        p.raw(&(-1i32).to_le_bytes());
        p.raw(&[28, 0, 2]);
        p.raw(&[0; 4]);
        p.raw(&[0; 5]);
        let mut inv = Inventory::default();
        let reply = inv
            .batch(Request::read_batch(&mut Reader(&p.0))?, true, 0)
            .0;
        assert_eq!(
            reply.0,
            [0x94, 1, 1, 0, 1, 1, 1, 28, 0, 1, 2, 2, 12, 1, 2, 0, 1, 0, 0]
        );
        let hand = Hand {
            slot: 2,
            stack: Stack::default(),
        };
        let packet = hand.equipment(4);
        inv.select(4, &mut Reader(&packet.0[1..]), &mut Vec::new())?;
        assert_eq!(inv.hand().stack.count, 12);
        let reply = inv
            .batch(Request::read_batch(&mut Reader(&p.0))?, true, 0)
            .0;
        assert_eq!(reply.0, [0x94, 1, 1, 1, 1, 0]);
        Ok(())
    }
}
