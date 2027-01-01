//! Private UI inputs for PNX StonecutterInventory, SmithingInventory and
//! GrindstoneInventory. Inputs use the same evacuation and save path as crafting.
use super::{Inventory, Item, Packet, Stack, Window};
use crate::bedrock::{states, Pos};
use anyhow::{ensure, Context, Result};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::bedrock) enum Station {
    Cutter,
    Smith,
    Grind,
}
impl Station {
    pub(in crate::bedrock) fn at(id: i32) -> Option<Self> {
        match states::name(id).or_else(|| Item::by_block(id).map(|v| v.1))? {
            "stonecutter_block" | "stonecutter" => Some(Self::Cutter),
            "smithing_table" => Some(Self::Smith),
            "grindstone" => Some(Self::Grind),
            _ => None,
        }
    }
    pub(super) fn window(self) -> u8 {
        match self {
            Self::Cutter => 29,
            Self::Smith => 33,
            Self::Grind => 26,
        }
    }
    fn layout(self) -> (usize, &'static [u8]) {
        match self {
            Self::Cutter => (3, &[53]),
            Self::Smith => (51, &[3, 4, 61]),
            Self::Grind => (16, &[50, 51]),
        }
    }
    pub(super) fn input(self, ui: u8, slot: u8) -> Option<usize> {
        let (start, ids) = self.layout();
        let i = (slot as usize).checked_sub(start)?;
        (ids.get(i) == Some(&ui)).then_some(i)
    }
    pub(super) fn accepts(self, index: usize, item: Item) -> bool {
        match self {
            Self::Grind => {
                index < 2
                    && (durability(item).is_some() || item.identifier() == Some("enchanted_book"))
            }
            _ => super::crafting::station_input(self, index, item),
        }
    }
}
impl Inventory {
    pub(super) fn station(&self) -> Option<Station> {
        if let Some(Window::Station(_, kind)) = self.open {
            Some(kind)
        } else {
            None
        }
    }
    pub(super) fn grid_layout(&self) -> (usize, usize) {
        if let Some(kind) = self.station() {
            let (start, ids) = kind.layout();
            (start, ids.len())
        } else if self.table().is_some() {
            (32, 9)
        } else {
            (28, 4)
        }
    }
    pub(in crate::bedrock) fn open_station(
        &mut self,
        pos: Pos,
        station: Station,
        actor: u32,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        self.request_window(Window::Station(pos, station), actor, out)
    }
}

fn durability(item: Item) -> Option<u16> {
    item.tool()
        .map(|t| t.durability)
        .or_else(|| item.armor().map(|a| a.2))
}

// Minimum enchantability for the enchantments supported by this inventory.
// The server rolls the return, ignoring any repair cost in the request.
fn value(item: Item) -> u32 {
    let mut sum = 0;
    for (name, base, step) in [
        ("protection", 1, 11),
        ("fire_protection", 10, 8),
        ("feather_falling", 5, 6),
        ("blast_protection", 5, 8),
        ("projectile_protection", 3, 6),
        ("thorns", 10, 20),
        ("respiration", 10, 10),
        ("aqua_affinity", 1, 0),
        ("sharpness", 1, 11),
        ("knockback", 5, 20),
        ("fire_aspect", 10, 20),
        ("looting", 15, 9),
        ("efficiency", 1, 10),
        ("silk_touch", 15, 0),
        ("unbreaking", 5, 8),
        ("fortune", 15, 9),
        ("power", 1, 10),
        ("punch", 12, 20),
        ("flame", 20, 0),
        ("infinity", 20, 0),
        ("frost_walker", 10, 10),
        ("mending", 25, 0),
        ("swift_sneak", 25, 25),
    ] {
        if let Some(level) = item.level(name).checked_sub(1) {
            sum += base + u32::from(level) * step;
        }
    }
    sum
}
pub(super) fn grind(slots: &[Stack]) -> Result<(Item, i32)> {
    let mut inputs = slots.iter().filter(|s| s.count != 0);
    let first = inputs.next().context("empty grindstone")?;
    ensure!(
        slots.iter().all(|s| s.count <= 1 && s.packed.is_none()),
        "bad grindstone stack"
    );
    let mut result = first.item;
    let mut xp = value(result);
    let mut curse = result.level("vanishing");
    if let Some(second) = inputs.next() {
        ensure!(result.id == second.item.id, "different equipment");
        let max = durability(result).context("not repairable")?;
        let remaining = (max - result.damage) + (max - second.item.damage) + max / 20;
        result.damage = max.saturating_sub(remaining);
        xp += value(second.item);
        curse = curse.max(second.item.level("vanishing"));
    } else {
        ensure!(xp > 0, "no enchantment to remove");
        if result.identifier() == Some("enchanted_book") && curse == 0 {
            result = Item::by_name("book").context("book")?;
        }
    }
    result.levels.fill(0);
    result.levels[super::enchant::parse("vanishing", None).unwrap().0] = curse;
    let min = xp.div_ceil(2);
    Ok((
        result,
        (min + getrandom::u32().unwrap_or(0) % (xp - min + 1)) as i32,
    ))
}
