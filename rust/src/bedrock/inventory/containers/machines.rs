//! Server-side machines. Slots follow Bedrock ContainerUIIds. Timing and fuel
//! follow PNX BlockEntityFurnace, BlockEntityBrewingStand and BlockEntityHopper.
use super::*;
use crate::bedrock::{
    states::{self, number, set},
    world_event::Kind,
    Game,
};
use std::collections::HashMap;
use Container::*;

static FUEL: LazyLock<HashMap<&str, u16>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../protocol/2259/pnx_fuel.json")).unwrap()
});
static BREWS: LazyLock<Vec<(&str, u8, u8)>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../protocol/2259/brewing.json")).unwrap()
});

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub(in crate::bedrock) struct Progress {
    pub(super) elapsed: u16,
    remaining: u16,
    total: u16,
    // Accumulate tenths, then round the fractional point once per claim.
    #[serde(default)]
    xp_tenths: u32,
}
impl Progress {
    pub(in crate::bedrock) fn reward(self) -> i32 {
        let fraction = self.xp_tenths % 10;
        (self.xp_tenths / 10) as i32
            + i32::from(fraction > 0 && getrandom::u32().unwrap_or(0) % 10 < fraction)
    }
    pub(super) fn claim(&mut self) -> i32 {
        let xp = self.reward();
        self.xp_tenths = 0;
        xp
    }
    pub(in crate::bedrock) fn idle(&self) -> bool {
        *self == Self::default()
    }
    pub(in crate::bedrock) fn valid(self, kind: Container) -> bool {
        self.idle()
            || (self.remaining <= self.total
                && match kind {
                    Brewing => self.total == 20 && self.elapsed < 400 && self.xp_tenths == 0,
                    Furnace | Blast | Smoker => {
                        self.total <= 20000 && self.elapsed < 200 && self.xp_tenths <= 327670
                    }
                    _ => false,
                })
    }
}

fn bottle(name: &str) -> bool {
    matches!(name, "potion" | "splash_potion" | "lingering_potion")
}
fn brew(input: Item, ingredient: Item) -> Option<Item> {
    let name = input.identifier()?;
    if !bottle(name) {
        return None;
    }
    let reagent = ingredient.identifier()?;
    let output = match (name, reagent) {
        ("potion", "gunpowder") => "splash_potion",
        ("splash_potion", "dragon_breath") => "lingering_potion",
        _ => {
            let &(_, _, meta) = BREWS
                .iter()
                .find(|&&(r, m, _)| r == reagent && m == input.meta)?;
            return Some(Item { meta, ..input });
        }
    };
    Some(Item {
        meta: input.meta,
        ..Item::by_name(output)?
    })
}

fn smelt(kind: Container, input: Item) -> Option<Item> {
    let name = input.identifier()?;
    let (special, output) = match name.strip_prefix("deepslate_").unwrap_or(name) {
        "iron_ore" | "raw_iron" => (Blast, "iron_ingot"),
        "gold_ore" | "raw_gold" | "nether_gold_ore" => (Blast, "gold_ingot"),
        "copper_ore" | "raw_copper" => (Blast, "copper_ingot"),
        "ancient_debris" => (Blast, "netherite_scrap"),
        "diamond_ore" => (Blast, "diamond"),
        "emerald_ore" => (Blast, "emerald"),
        "coal_ore" => (Blast, "coal"),
        "quartz_ore" => (Blast, "quartz"),
        "lapis_ore" => (Blast, "lapis_lazuli"),
        "redstone_ore" => (Blast, "redstone"),
        "beef" => (Smoker, "cooked_beef"),
        "chicken" => (Smoker, "cooked_chicken"),
        "mutton" => (Smoker, "cooked_mutton"),
        "porkchop" => (Smoker, "cooked_porkchop"),
        "cod" => (Smoker, "cooked_cod"),
        "salmon" => (Smoker, "cooked_salmon"),
        "rabbit" => (Smoker, "cooked_rabbit"),
        "potato" => (Smoker, "baked_potato"),
        "kelp" => (Smoker, "dried_kelp"),
        "sand" | "red_sand" => (Furnace, "glass"),
        "clay_ball" => (Furnace, "brick"),
        "clay" => (Furnace, "hardened_clay"),
        "cobblestone" => (Furnace, "stone"),
        "cobbled_deepslate" => (Furnace, "deepslate"),
        "stone" => (Furnace, "smooth_stone"),
        "stone_bricks" => (Furnace, "cracked_stone_bricks"),
        "netherrack" => (Furnace, "netherbrick"),
        "sandstone" => (Furnace, "smooth_sandstone"),
        "red_sandstone" => (Furnace, "smooth_red_sandstone"),
        "basalt" => (Furnace, "smooth_basalt"),
        "wet_sponge" => (Furnace, "sponge"),
        "cactus" => (Furnace, "green_dye"),
        "sea_pickle" => (Furnace, "lime_dye"),
        n if n.ends_with("_log") || n.ends_with("_wood") => (Furnace, "charcoal"),
        n if n.ends_with("_terracotta") && kind == Furnace => {
            return Item::by_name(&n.replace("_terracotta", "_glazed_terracotta"))
        }
        _ => return None,
    };
    if kind != Furnace && kind != special {
        return None;
    }
    Item::by_name(output)
}

impl Container {
    pub(in crate::bedrock) fn machine(id: i32) -> Option<Self> {
        Some(match states::name(id)? {
            "barrel" => Barrel,
            "hopper" => Hopper,
            "dropper" => Dropper,
            "dispenser" => Dispenser,
            "furnace" | "lit_furnace" => Furnace,
            "smoker" | "lit_smoker" => Smoker,
            "blast_furnace" | "lit_blast_furnace" => Blast,
            "brewing_stand" => Brewing,
            _ => return None,
        })
    }
    pub(in crate::bedrock::inventory) fn window(self) -> u8 {
        match self {
            Furnace => 2,
            Brewing => 4,
            Dispenser => 6,
            Dropper => 7,
            Hopper => 8,
            Blast => 27,
            Smoker => 28,
            _ => 0,
        }
    }
    pub(super) fn size(self) -> usize {
        match self {
            Furnace | Smoker | Blast => 3,
            Hopper | Brewing => 5,
            Dropper | Dispenser => 9,
            _ => CAPACITY,
        }
    }
    pub(in crate::bedrock::inventory) fn slot(self, ui: u8, slot: u8) -> bool {
        if slot as usize >= self.size() {
            return false;
        }
        match self {
            Furnace | Blast | Smoker => {
                matches!((ui, slot), (24, 1) | (26, 2) | (25, 0))
                    || (slot == 0 && matches!((self, ui), (Blast, 45) | (Smoker, 46)))
            }
            Brewing => matches!((ui, slot), (9, 0) | (10, 1..=3) | (11, 4)),
            Barrel => matches!(ui, 7 | 58),
            Shulker => matches!(ui, 7 | 30),
            _ => ui == 7,
        }
    }
    pub(in crate::bedrock::inventory) fn accepts(self, i: usize, item: Item) -> bool {
        let name = item.identifier().unwrap_or("");
        match self {
            Furnace | Blast | Smoker => match i {
                0 => smelt(self, item).is_some(),
                1 => FUEL.contains_key(name),
                _ => false,
            },
            Brewing => match i {
                0 => {
                    matches!(name, "dragon_breath" | "gunpowder")
                        || BREWS.iter().any(|x| x.0 == name)
                }
                1..=3 => bottle(name) || name == "glass_bottle",
                4 => name == "blaze_powder",
                _ => false,
            },
            Shulker => !item.is_shulker(),
            _ => true,
        }
    }
}

impl Contents {
    pub(in crate::bedrock) fn fullness(&self, kind: Container) -> u8 {
        if kind == Ender || self.empty() {
            return 0;
        }
        let sum = self.fill_ratio(kind);
        1 + (14. * sum).floor().min(14.) as u8
    }
    fn fill_ratio(&self, kind: Container) -> f64 {
        let sum: f64 = self.0[..kind.size()]
            .iter()
            .filter(|s| s.count > 0)
            .map(|s| f64::from(s.count) / f64::from(s.item.limit()))
            .sum();
        sum / kind.size() as f64
    }
    pub(in crate::bedrock) fn collect_drop(&mut self, stack: &Stack) -> u8 {
        let mut remaining = stack.count;
        for slot in &mut self.0[..Hopper.size()] {
            let n = remaining.min(stack.item.limit().saturating_sub(slot.count));
            if n == 0 {
                continue;
            }
            let mut part = stack.clone();
            part.count = n;
            if slot.add(part).is_ok() {
                remaining -= n;
            }
            if remaining == 0 {
                break;
            }
        }
        stack.count - remaining
    }
    fn cook(&mut self, kind: Container) {
        let p = &mut self.1;
        let output = smelt(kind, self.0[0].item).filter(|&out| {
            self.0[2].count == 0 || (self.0[2].item == out && self.0[2].count < out.limit())
        });
        let speed = if kind == Furnace { 1 } else { 2 };
        if output.is_some() && p.remaining == 0 {
            let fuel = &mut self.0[1];
            if let Some((name, &ticks)) =
                fuel.item.identifier().and_then(|n| Some((n, FUEL.get(n)?)))
            {
                fuel.remove(1).unwrap();
                if name == "lava_bucket" {
                    *fuel = Stack::loose(Item::by_name("bucket").unwrap(), 1);
                }
                p.total = ticks;
                p.remaining = ticks;
            }
        }
        if let Some(out) = output.filter(|_| p.remaining > 0) {
            p.elapsed += 2 * speed;
            if p.elapsed >= 200 {
                let xp = match out.identifier().unwrap_or("") {
                    "netherite_scrap" => 20,
                    "gold_ingot" | "diamond" | "emerald" | "green_dye" | "lime_dye" => 10,
                    "iron_ingot" | "copper_ingot" | "redstone" | "lapis_lazuli" => 7,
                    "baked_potato" | "dried_kelp" | "charcoal" | "sponge" | "brick"
                    | "netherbrick" | "hardened_clay" => 3,
                    name if name.starts_with("cooked_") => 3,
                    _ => 1,
                };
                p.xp_tenths = (p.xp_tenths + xp).min(327670);
                self.0[0].remove(1).unwrap();
                self.0[2].add(Stack::loose(out, 1)).unwrap();
                p.elapsed = 0;
            }
        } else {
            p.elapsed = 0;
        }
        p.remaining = p.remaining.saturating_sub(2 * speed);
        if p.remaining == 0 {
            p.total = 0;
        }
    }
    fn infuse(&mut self) -> bool {
        let p = &mut self.1;
        let ingredient = self.0[0].item;
        let outputs = self.0[1..4]
            .iter()
            .map(|s| brew(s.item, ingredient))
            .collect::<Vec<_>>();
        if outputs.iter().all(Option::is_none) {
            p.elapsed = 0;
            return false;
        }
        if p.remaining == 0 {
            if self.0[4].item.identifier() != Some("blaze_powder") {
                return false;
            }
            self.0[4].remove(1).unwrap();
            p.remaining = 20;
            p.total = 20;
        }
        p.elapsed += 2;
        if p.elapsed < 400 {
            return false;
        }
        p.elapsed = 0;
        p.remaining -= 1;
        self.0[0].remove(1).unwrap();
        for (slot, item) in self.0[1..4].iter_mut().zip(outputs) {
            if let Some(result) = item {
                slot.item = result;
            }
        }
        true
    }
}

impl Slot {
    pub(super) fn machine_data(&self, world: &Terrain, out: &mut Vec<Packet>) {
        let Some((pos, kind @ (Brewing | Furnace | Blast | Smoker))) = self.inventory.container()
        else {
            return;
        };
        let p = world.container(pos).1;
        let time = if kind == Brewing && p.elapsed > 0 {
            400 - p.elapsed
        } else {
            p.elapsed
        };
        let data = [time, p.remaining, p.total, (p.xp_tenths / 10) as u16];
        let count = if kind == Brewing { 3 } else { 4 };
        for (key, value) in data.into_iter().take(count).enumerate() {
            let mut packet = Packet::new(0x33);
            packet.raw(&[self.inventory.window]);
            packet.int(key as i32);
            packet.int(value as i32);
            out.push(packet);
        }
    }
}

fn outlet([x, y, z]: Pos, id: i32) -> Pos {
    match number(id, "facing_direction") {
        Some(1) => [x, y + 1, z],
        Some(2) => [x, y, z - 1],
        Some(3) => [x, y, z + 1],
        Some(4) => [x - 1, y, z],
        Some(5) => [x + 1, y, z],
        _ => [x, y - 1, z],
    }
}
impl Terrain {
    pub(in crate::bedrock) fn publish(&self, pos: Pos, contents: Arc<Contents>) -> Arc<Contents> {
        let changed = self.container(pos).0 != contents.0;
        let result = self.set_container(pos, contents);
        if changed {
            self.notify_comparators(pos);
            if let Some(pair) = self.chest_pair(pos) {
                self.notify_comparators(if pos == pair[0] { pair[1] } else { pair[0] });
            }
        }
        let id = self.get(pos);
        if Container::machine(id).is_some() {
            self.ticking.lock().unwrap().wake(pos, id);
        }
        result
    }
    pub(in crate::bedrock) fn signal_from_inventory(&self, pos: Pos, kind: Container) -> u8 {
        if let Some([a, b]) = self.chest_pair(pos) {
            let sum = self.container(a).fill_ratio(kind) + self.container(b).fill_ratio(kind);
            if sum == 0. {
                return 0;
            }
            return 1 + (7. * sum).floor().min(14.) as u8;
        }
        self.container(pos).fullness(kind)
    }
    pub(in crate::bedrock) fn notify_comparators(&self, pos: Pos) {
        for near in crate::bedrock::fluids::adjacent(pos) {
            let id = self.get(near);
            if number(id, "output_subtract_bit").is_some() {
                self.ticking.lock().unwrap().wake(near, id);
            }
        }
    }

    // Called under the same player lock as Inventory::commit_container.
    fn pipe(&self, from: Pos, to: Pos) -> bool {
        let Some(source) = Container::at(self.get(from)).filter(|k| *k != Ender) else {
            return false;
        };
        let Some(target) = Container::at(self.get(to)).filter(|k| *k != Ender) else {
            return false;
        };
        let sources = self.chest_pair(from);
        let targets = self.chest_pair(to);
        if from == to || sources.is_some_and(|pair| pair.contains(&to)) {
            return false;
        }
        let halves =
            |pair: Option<[Pos; 2]>, pos| pair.map_or([Some(pos), None], |ab| ab.map(Some));
        for a in halves(sources, from).into_iter().flatten() {
            for b in halves(targets, to).into_iter().flatten() {
                if self.pipe_between(a, source, b, target) {
                    return true;
                }
            }
        }
        false
    }
    fn pipe_between(&self, from: Pos, source: Container, to: Pos, target: Container) -> bool {
        let mut input = self.container(from);
        let mut output = self.container(to);
        for i in 0..source.size() {
            let stack = &input.0[i];
            if stack.count == 0
                || match source {
                    Furnace | Smoker | Blast => {
                        i != 2 && !(i == 1 && stack.item.identifier() == Some("bucket"))
                    }
                    Brewing => !(1..=3).contains(&i),
                    _ => false,
                }
            {
                continue;
            }
            for j in 0..target.size() {
                let top = from[1] > to[1];
                if !target.accepts(j, stack.item)
                    || match target {
                        Furnace | Smoker | Blast => top != (j == 0),
                        Brewing => top != (j == 0),
                        _ => false,
                    }
                {
                    continue;
                }
                let mut single = stack.clone();
                single.count = 1;
                if Arc::make_mut(&mut output).0[j].add(single).is_err() {
                    continue;
                }
                Arc::make_mut(&mut input).0[i].remove(1).unwrap();
                self.publish(from, input);
                self.publish(to, output);
                return true;
            }
        }
        false
    }
}
impl Game {
    pub(in crate::bedrock) fn tick_machine(
        &self,
        pos: Pos,
        id: i32,
        kind: Container,
        powered: bool,
    ) {
        let world = &self.terrain;
        let old = world.container(pos);
        let mut new_id = id;
        match kind {
            Hopper => {
                if !powered {
                    world.pipe(pos, outlet(pos, id));
                    let above = [pos[0], pos[1] + 1, pos[2]];
                    if Container::at(world.get(above)).is_some() {
                        world.pipe(above, pos);
                    } else {
                        self.hopper_pickup(pos);
                    }
                }
                new_id = set(id, "toggle_bit", u8::from(powered)).unwrap_or(id);
            }
            Dispenser | Dropper => {
                if powered && number(id, "triggered_bit") == Some(0) {
                    let target = outlet(pos, id);
                    if kind == Dropper && Container::at(world.get(target)).is_some() {
                        world.pipe(pos, target);
                    } else if let Some(i) = old.0.iter().position(|s| s.count > 0) {
                        let mut next = old.clone();
                        let stack = Arc::make_mut(&mut next).0[i].remove(1).unwrap();
                        let shot = if kind == Dispenser {
                            self.dispense(pos, target, stack.item)
                        } else {
                            None
                        };
                        match shot {
                            Some(true) => {
                                world.set_container(pos, next);
                            }
                            Some(false) => {}
                            None => {
                                self.spawn_loot(
                                    target.map(|v| v as f32 + 0.5),
                                    &[stack],
                                    0,
                                    || {
                                        world.set_container(pos, next);
                                        true
                                    },
                                );
                            }
                        }
                    }
                }
                new_id = set(id, "triggered_bit", u8::from(powered)).unwrap_or(id);
            }
            Furnace | Smoker | Blast | Brewing => {
                let mut next = (*old).clone();
                if kind == Brewing {
                    if next.infuse() {
                        self.emit(
                            pos.map(|n| n as f32 + 0.5),
                            Kind::Play("block.brewing_stand.brew"),
                            -1,
                        );
                    }
                    for (i, key) in [
                        "brewing_stand_slot_a_bit",
                        "brewing_stand_slot_b_bit",
                        "brewing_stand_slot_c_bit",
                    ]
                    .iter()
                    .enumerate()
                    {
                        new_id =
                            set(new_id, key, u8::from(next.0[i + 1].count > 0)).unwrap_or(new_id);
                    }
                } else {
                    next.cook(kind);
                    let name = states::name(id).unwrap();
                    let base = name.strip_prefix("lit_").unwrap_or(name);
                    if (next.1.remaining > 0) != (base != name) {
                        let family = if next.1.remaining > 0 {
                            format!("lit_{base}")
                        } else {
                            base.to_owned()
                        };
                        new_id = states::counterpart(id, &family).unwrap_or(id);
                    }
                }
                if *old != next {
                    world.publish(pos, Arc::new(next));
                }
            }
            _ => return,
        }
        if new_id != id {
            world.machine_state(pos, id, new_id, &world.container(pos));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::inventory::{Action, Change, Request, Slot as Target};
    use crate::config::Settings;
    fn game() -> Game {
        Game::new(&Settings::parse("gamemode=survival").unwrap()).unwrap()
    }
    fn stack(n: &str) -> Stack {
        Stack::loose(Item::by_name(n).unwrap(), 1)
    }
    fn place(g: &Game, p: Pos, name: &str, items: &[(usize, &str)]) {
        assert!(g.terrain.change(
            p,
            AIR,
            states::first(name).unwrap_or_else(|| Item::by_name(name).unwrap().block as i32)
        ));
        let mut contents = Contents::default();
        for &(i, n) in items {
            contents.0[i] = stack(n);
        }
        g.terrain.publish(p, Arc::new(contents));
    }
    fn tick(g: &Game, n: usize) {
        for _ in 0..n {
            g.tick_blocks(std::iter::empty());
        }
    }
    #[test]
    fn furnace_resumes_mid_burn_and_preserves_facing() -> Result<()> {
        let path = std::env::temp_dir().join(format!("machine-{}", getrandom::u64().unwrap()));
        let pos = [0, 4, 0];
        {
            let mut g = game();
            g.terrain.attach(&path, "flat")?;
            place(&g, pos, "furnace", &[(0, "raw_iron"), (1, "coal")]);
            tick(&g, 94);
            let t = g.terrain.container(pos);
            assert_eq!(t.1.elapsed, 94);
            assert_eq!(t.0[1].count, 0);
            assert_eq!(states::name(g.terrain.get(pos)), Some("lit_furnace"));
            assert!(!g.terrain.remove_block(pos, g.terrain.get(pos)));
            g.terrain.save()?;
        }
        {
            let mut g = game();
            g.terrain.attach(&path, "flat")?;
            tick(&g, 106);
            let t = g.terrain.container(pos);
            assert_eq!(t.1.remaining, 1400);
            assert_eq!(t.0[2].item, stack("iron_ingot").item);
            assert_eq!(t.0[0].count, 0);
            tick(&g, 1400);
            assert_eq!(g.terrain.get(pos), states::first("furnace").unwrap());
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }
    #[test]
    fn furnace_window_rejects_fake_output_and_wrong_slots() -> Result<()> {
        let g = game();
        let pos = [1, 4, 1];
        place(&g, pos, "furnace", &[]);
        let mut inv = Inventory::default();
        inv.open_container(pos, Furnace, &g.terrain, 1, &mut vec![])?;
        inv.apply_command(Change::Give(stack("raw_iron").item, 1))
            .unwrap();
        let hand = Target {
            container: 12,
            slot: 0,
            expected: inv.hand().stack.id,
        };
        let transfer = |container, slot| Request {
            id: -1,
            actions: vec![Action::Transfer(
                1,
                hand,
                Target {
                    container,
                    slot,
                    expected: 0,
                },
            )],
        };
        for (ui, n) in [(7, 0), (25, 1), (24, 1), (26, 2), (25, 26)] {
            assert!(inv.apply(&transfer(ui, n), false).is_err());
            assert_eq!(inv.hand().stack.count, 1);
        }
        inv.apply(&transfer(25, 0), false)?;
        inv.commit_container(&g.terrain);
        assert_eq!(g.terrain.container(pos).0[0].item, stack("raw_iron").item);
        Ok(())
    }
    #[test]
    fn different_furnace_recipes_and_full_output() {
        assert!(smelt(Blast, stack("beef").item).is_none());
        assert!(smelt(Smoker, stack("raw_gold").item).is_none());
        let g = game();
        let pos = [0, 4, 1];
        place(&g, pos, "smoker", &[(0, "beef"), (1, "lava_bucket")]);
        place(
            &g,
            [1, 4, 1],
            "blast_furnace",
            &[(0, "raw_gold"), (1, "coal"), (2, "sand")],
        );
        tick(&g, 100);
        let cooked = g.terrain.container(pos);
        assert_eq!(cooked.0[2].item, stack("cooked_beef").item);
        assert_eq!(cooked.0[1].item, stack("bucket").item);
        let blocked = g.terrain.container([1, 4, 1]);
        assert_eq!(blocked.0[1].count, 1);
        assert_eq!(blocked.0[0].count, 1);
    }
    #[test]
    fn brewing_uses_one_ingredient_for_three_bottles() -> Result<()> {
        let g = game();
        let pos = [0, 4, 1];
        place(
            &g,
            pos,
            "brewing_stand",
            &[
                (0, "nether_wart"),
                (1, "potion"),
                (2, "splash_potion"),
                (3, "lingering_potion"),
                (4, "blaze_powder"),
            ],
        );
        tick(&g, 398);
        assert_eq!(g.terrain.container(pos).0[1].item.meta, 0);
        tick(&g, 2);
        let items = g.terrain.container(pos);
        assert!(items.0[1..4].iter().all(|s| s.item.meta == 4));
        assert_eq!(items.1.remaining, 19);
        assert_eq!(items.0[0].count, 0);
        assert_eq!(items.0[4].count, 0);
        Contents::load(items.save()?, Brewing)?;
        for &(reagent, m, n) in BREWS.iter() {
            let input = Item {
                meta: m,
                ..stack("potion").item
            };
            assert_eq!(brew(input, stack(reagent).item).unwrap().meta, n);
        }
        Ok(())
    }
    #[test]
    fn dispenser_fires_once_per_rising_edge() {
        let g = game();
        let pos = [0, 5, 0];
        place(&g, pos, "dispenser", &[(0, "snowball"), (1, "arrow")]);
        let source = [1, 5, 0];
        place(&g, source, "redstone_block", &[]);
        tick(&g, 12);
        assert_eq!(g.terrain.container(pos).0[1].count, 1);
        assert_eq!(g.terrain.container(pos).0[0].count, 0);
        g.terrain.change(source, g.terrain.get(source), AIR);
        tick(&g, 4);
        place(&g, source, "redstone_block", &[]);
        tick(&g, 4);
        assert!(g.terrain.container(pos).empty());
    }
    #[test]
    fn locked_hopper_resumes_and_pipes_into_furnace() {
        let g = game();
        let pos = [1, 4, 1];
        place(&g, pos, "furnace", &[(1, "coal")]);
        place(&g, [1, 5, 1], "hopper", &[]);
        place(&g, [1, 6, 1], "barrel", &[(0, "sand")]);
        place(&g, [2, 5, 1], "redstone_block", &[]);
        tick(&g, 24);
        assert_eq!(g.terrain.container([1, 6, 1]).0[0].count, 1);
        g.terrain
            .change([2, 5, 1], states::first("redstone_block").unwrap(), AIR);
        tick(&g, 216);
        assert!(g.terrain.container([1, 5, 1]).empty());
        assert!(g.terrain.container([1, 6, 1]).empty());
        assert_eq!(g.terrain.container(pos).0[2].item, stack("glass").item);
    }

    #[test]
    fn hopper_lock_partial_absorption_and_orbs() {
        let g = game();
        let w = &g.terrain;
        let pos = [0, 4, 0];
        place(&g, pos, "hopper", &[]);
        place(&g, [1, 4, 0], "redstone_block", &[]);
        let mut full = Contents::default();
        for slot in &mut full.0[..5] {
            *slot = Stack::loose(stack("stone").item, 64);
        }
        full.0[4].count = 63;
        w.publish(pos, Arc::new(full));
        let drop = Stack::loose(stack("stone").item, 5);
        assert!(g.animal_drops([0.5, 5., 0.5], &[drop], 3));
        tick(&g, 8);
        assert_eq!(w.container(pos).0[4].count, 63);
        w.change([1, 4, 0], w.get([1, 4, 0]), AIR);
        tick(&g, 8);
        assert_eq!(w.container(pos).0[4].count, 64);
        assert_eq!(g.drops.count(), 2);
        w.publish(pos, Arc::default());
        tick(&g, 8);
        assert_eq!(w.container(pos).0[0].count, 4);
        assert_eq!(g.drops.count(), 1);
    }
    #[test]
    fn comparator_tracks_inventory_changes_without_a_block_replacement() {
        let g = game();
        let pos = [0, 4, 0];
        let w = &g.terrain;
        place(&g, [0, 4, -1], "barrel", &[(0, "stone")]);
        let cmp = states::orient(states::first("unpowered_comparator").unwrap(), 1, 1., 0.);
        w.change(pos, AIR, cmp);
        place(&g, [0, 4, 1], "redstone_wire", &[]);
        tick(&g, 5);
        let output = || number(w.get([0, 4, 1]), "redstone_signal");
        assert_eq!(output(), Some(1));
        let mut full = Contents::default();
        for s in &mut full.0 {
            *s = Stack::loose(stack("stone").item, 64);
        }
        w.publish([0, 4, -1], Arc::new(full));
        tick(&g, 5);
        assert_eq!(output(), Some(15));
        let old = w.get(pos);
        w.change(pos, old, set(old, "output_subtract_bit", 1).unwrap());
        place(&g, [1, 4, 0], "redstone_block", &[]);
        tick(&g, 5);
        assert_eq!(output(), Some(0));
    }
    #[test]
    fn normal_world_reopens_a_working_machine_even_when_flat_requested() -> Result<()> {
        let path = std::env::temp_dir().join(format!("normal-smelt-{}", getrandom::u64().unwrap()));
        let pos;
        {
            let mut g = game();
            g.terrain.environment.get_mut().unwrap().seed = -879462;
            g.terrain.attach_world(&path, "overworld", false)?;
            pos = g.terrain.environment.lock().unwrap().spawn;
            place(&g, pos, "smoker", &[(0, "beef"), (1, "coal")]);
            tick(&g, 50);
            g.terrain.save()?;
        }
        {
            let mut g = game();
            g.terrain.attach_world(&path, "overworld", true)?;
            // A smoker advances twice per tick on the 200-unit progress bar.
            assert_eq!(g.terrain.container(pos).1.elapsed, 100);
            tick(&g, 50);
            assert_eq!(
                g.terrain.container(pos).0[2].item,
                stack("cooked_beef").item
            );
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn hopper_preserves_smelting_xp_for_next_manual_withdrawal() -> Result<()> {
        let g = game();
        let w = &g.terrain;
        let pos = [1, 5, 1];
        place(&g, pos, "furnace", &[(0, "raw_gold"), (1, "coal")]);
        place(&g, [1, 4, 1], "barrel", &[]);
        tick(&g, 200);
        assert!(w.pipe(pos, [1, 4, 1]));
        assert_eq!(w.container(pos).1.xp_tenths, 10);
        let mut next = w.container(pos);
        Arc::make_mut(&mut next).0[0] = stack("raw_gold");
        w.publish(pos, next);
        tick(&g, 200);
        let mut inv = Inventory::default();
        inv.open_container(pos, Furnace, w, 1, &mut vec![])?;
        let output = Target {
            container: 26,
            slot: 2,
            expected: inv.slots[PERSONAL + 2].id,
        };
        let hand = Target {
            container: 12,
            slot: 0,
            expected: 0,
        };
        inv.apply(
            &Request {
                id: -1,
                actions: vec![Action::Transfer(1, output, hand)],
            },
            false,
        )?;
        assert_eq!(inv.commit_container(w), 2);
        assert_eq!(inv.commit_container(w), 0);
        assert_eq!(w.container(pos).1.xp_tenths, 0);
        Ok(())
    }

    #[test]
    fn hopper_uses_both_halves_of_double_chest() {
        let g = game();
        let w = &g.terrain;
        let id = set(
            states::first("chest").unwrap(),
            "minecraft:cardinal_direction",
            "north",
        )
        .unwrap();
        let a = [0, 4, 0];
        let b = [1, 4, 0];
        let h = [0, 5, 0];
        w.change(a, AIR, id);
        w.change(b, AIR, id);
        let mut full = Contents::default();
        full.0
            .fill(Stack::loose(Item::by_name("stone").unwrap(), 64));
        w.publish(a, Arc::new(full));
        assert_eq!(w.signal_from_inventory(b, Chest), 8);
        place(&g, h, "hopper", &[(0, "diamond")]);
        assert!(w.pipe(h, a));
        assert_eq!(w.container(b).0[0].item.identifier(), Some("diamond"));
        w.publish(a, EMPTY.clone());
        assert!(w.pipe(a, h));
        assert_eq!(w.container(h).0[0].item.identifier(), Some("diamond"));
        assert!(w.container(b).empty());
    }
}
