//! Transactional adaptations of PNX Block*::onActivate and Item*::onActivate.
use crate::bedrock::{
    inventory::{Item, Kind, Stack},
    simulation,
    states::{self, first, get, number, set},
    wire::Packet,
    world::AIR,
    world_event::Kind as Event,
    Game, Pos, Slot,
};
use crate::config::GameMode;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

static COMPOST: LazyLock<HashMap<&str, u8>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../protocol/2259/pnx_compost.json")).unwrap()
});

#[derive(Clone, Copy)]
enum Cost {
    Free,
    Consume,
    Exchange(&'static str),
    Wear,
    Bite,
}
struct Use {
    edits: Vec<(Pos, i32, i32)>,
    cost: Cost,
    sound: &'static str,
    drop: Option<Stack>,
}
impl Use {
    fn new(pos: Pos, old: i32, new: i32, cost: Cost, sound: &'static str) -> Self {
        Self {
            edits: vec![(pos, old, new)],
            cost,
            sound,
            drop: None,
        }
    }
    fn with_drop(mut self, item: &str, n: u8) -> Option<Self> {
        self.drop = Some(Stack::loose(Item::by_name(item)?, n));
        Some(self)
    }
}
fn rng(n: u32) -> u8 {
    (getrandom::u32().unwrap_or(0) % n) as u8
}

fn cauldron(id: i32, held: &str, meta: u8) -> Option<(i32, Cost, &'static str)> {
    let level = number(id, "fill_level")?;
    let fluid = get(id, "cauldron_liquid")?;
    let fill = |kind: &str, n| set(set(id, "cauldron_liquid", kind)?, "fill_level", n);
    let empty = first("cauldron")?;
    match held {
        "bucket" if level == 6 => Some(match fluid {
            "lava" => (empty, Cost::Exchange("lava_bucket"), "bucket.fill.lava"),
            "powder_snow" => (
                empty,
                Cost::Exchange("powder_snow_bucket"),
                "bucket.fill.powder_snow",
            ),
            _ => (empty, Cost::Exchange("water_bucket"), "bucket.fill.water"),
        }),
        "water_bucket" | "lava_bucket" | "powder_snow_bucket" => {
            let kind = held.strip_suffix("_bucket")?;
            let sound = match kind {
                "lava" => "bucket.empty.lava",
                "powder_snow" => "bucket.empty.powder_snow",
                _ => "bucket.empty.water",
            };
            let new = if level > 0 && fluid != kind {
                empty
            } else {
                fill(kind, 6)?
            };
            (new != id).then_some((new, Cost::Exchange("bucket"), sound))
        }
        "glass_bottle" if fluid == "water" && level >= 2 => Some((
            fill("water", level - 2)?,
            Cost::Exchange("water_potion"),
            "bottle.fill",
        )),
        "potion" if meta == 0 && level < 6 && fluid == "water" => Some((
            fill("water", (level + 2).min(6))?,
            Cost::Exchange("glass_bottle"),
            "bottle.empty",
        )),
        _ => None,
    }
}

fn on_block(
    slot: &Slot,
    game: &Game,
    pos: Pos,
    id: i32,
    name: &str,
    held: &str,
    face: u8,
) -> Option<Use> {
    use Cost::*;
    let item = slot.inventory.hand().stack.item;
    let edit = |new, cost, sound| Use::new(pos, id, new, cost, sound);
    if held == "bone_meal" && name != "nether_wart" {
        let n = if name == "sweet_berry_bush" {
            1
        } else {
            2 + rng(3)
        };
        if let Some(new) = simulation::grow(id, n) {
            return Some(edit(new, Consume, "item.use.on"));
        }
    }
    if name == held && name.ends_with("_slab") && !name.contains("double_") {
        let half = get(id, "minecraft:vertical_half")?;
        if (face == 1 && half == "bottom") || (face == 0 && half == "top") {
            let double = if name.ends_with("cut_copper_slab") {
                name.replace("cut_copper_slab", "double_cut_copper_slab")
            } else {
                name.replace("_slab", "_double_slab")
            };
            return Some(edit(first(&double)?, Consume, "place"));
        }
    }
    if name == held && !slot.movement.sneak_pressed {
        for (property, max) in [("candles", 3), ("height", 7), ("cluster_count", 3)] {
            if let Some(n) = number(id, property).filter(|&n| n < max) {
                return Some(edit(set(id, property, n + 1)?, Consume, "place"));
            }
        }
    }
    if name == "pumpkin" && item.tool_kind() == Some(Kind::Shears) {
        return edit(
            states::counterpart(id, "carved_pumpkin")?,
            Wear,
            "pumpkin.carve",
        )
        .with_drop("pumpkin_seeds", 4);
    }
    if let Some(lit) = number(id, "lit").filter(|_| name.ends_with("candle")) {
        if lit == 1 && held.is_empty() {
            return Some(edit(set(id, "lit", 0)?, Free, "extinguish"));
        }
    }
    if matches!(held, "flint_and_steel" | "fire_charge") {
        let cost = if held == "flint_and_steel" {
            Wear
        } else {
            Consume
        };
        if name.ends_with("candle") && number(id, "lit") == Some(0) {
            return Some(edit(set(id, "lit", 1)?, cost, "ignite"));
        }
        if number(id, "extinguished") == Some(1) {
            return Some(edit(set(id, "extinguished", 0)?, cost, "ignite"));
        }
    }
    if item.tool_kind() == Some(Kind::Shovel) && number(id, "extinguished") == Some(0) {
        return Some(edit(set(id, "extinguished", 1)?, Wear, "extinguish"));
    }
    match (name, held) {
        ("water", "glass_bottle") => {
            return Some(edit(id, Exchange("water_potion"), "bottle.fill"))
        }
        ("water", "bucket") if crate::bedrock::fluids::depth(id) == 0 => {
            return Some(edit(AIR, Exchange("water_bucket"), "bucket.fill.water"))
        }
        ("lava", "bucket") if crate::bedrock::fluids::depth(id) == 0 => {
            return Some(edit(AIR, Exchange("lava_bucket"), "bucket.fill.lava"))
        }
        ("powder_snow", "bucket") => {
            return Some(edit(
                AIR,
                Exchange("powder_snow_bucket"),
                "bucket.fill.powder_snow",
            ))
        }
        ("lava", "water_bucket") => {
            return Some(edit(
                crate::bedrock::fluids::cooled(id),
                Exchange("bucket"),
                "extinguish",
            ))
        }
        ("water", "lava_bucket") => {
            return Some(edit(
                Item::by_name("stone")?.block as i32,
                Exchange("bucket"),
                "extinguish",
            ))
        }
        ("cauldron", _) => {
            let (new, cost, sound) = cauldron(id, held, item.meta)?;
            return Some(edit(new, cost, sound));
        }
        ("sweet_berry_bush", _) if number(id, "growth")? >= 2 => {
            let count = 1 + rng(2) + u8::from(number(id, "growth") == Some(3));
            return edit(set(id, "growth", 1)?, Free, "block.sweet_berry_bush.pick")
                .with_drop("sweet_berries", count);
        }
        ("respawn_anchor", "glowstone") => {
            let n = number(id, "respawn_anchor_charge")?;
            return Some(edit(
                set(id, "respawn_anchor_charge", n + 1)?,
                Consume,
                "respawn_anchor.charge",
            ));
        }
        _ => {}
    }
    if !held.is_empty() && slot.movement.sneak_pressed {
        return None;
    }
    if name == "cake" && slot.vitals.food_level < 20 {
        let n = number(id, "bite_counter")?;
        return Some(edit(
            if n == 6 {
                AIR
            } else {
                set(id, "bite_counter", n + 1)?
            },
            Bite,
            "eat",
        ));
    }
    if name == "composter" {
        let n = number(id, "composter_fill_level")?;
        if n == 8 {
            return edit(first("composter")?, Free, "block.composter.empty")
                .with_drop("bone_meal", 1);
        }
        let success = rng(100) < *COMPOST.get(held)?;
        let sound = if !success {
            "block.composter.fill"
        } else if n == 7 {
            "block.composter.ready"
        } else {
            "block.composter.fill_success"
        };
        return Some(edit(
            set(id, "composter_fill_level", n + u8::from(success))?,
            Consume,
            sound,
        ));
    }
    if number(id, "button_pressed_bit") == Some(0) {
        return Some(edit(
            set(id, "button_pressed_bit", 1)?,
            Free,
            "button.click_on",
        ));
    }
    if matches!(name, "iron_door" | "iron_trapdoor") {
        return None;
    }
    if let Some(subtract) = number(id, "output_subtract_bit") {
        return Some(edit(
            set(id, "output_subtract_bit", 1 - subtract)?,
            Free,
            "block.click",
        ));
    }
    if matches!(name, "daylight_detector" | "daylight_detector_inverted") {
        let target = if name == "daylight_detector" {
            "daylight_detector_inverted"
        } else {
            "daylight_detector"
        };
        return Some(edit(states::counterpart(id, target)?, Free, "block.click"));
    }
    if let Some(delay) = number(id, "repeater_delay") {
        return Some(edit(
            set(id, "repeater_delay", (delay + 1) % 4)?,
            Free,
            "block.click",
        ));
    }
    if name == "barrel" {
        return None;
    }
    if let Some(open) = number(id, "open_bit") {
        let sound = match (name, open) {
            ("lever", _) => "block.click",
            (_, 0) if name.ends_with("gate") => "fence_gate.open",
            (_, _) if name.ends_with("gate") => "fence_gate.close",
            _ => door_sound(name, open == 0),
        };
        let mut action = edit(set(id, "open_bit", 1 - open)?, Free, sound);
        if let Some((other, expected)) = states::door_partner(pos, id) {
            if game.terrain.get(other) != expected {
                return None;
            }
            action
                .edits
                .push((other, expected, set(expected, "open_bit", 1 - open)?));
        }
        return Some(action);
    }
    None
}

pub(in crate::bedrock) fn door_sound(name: &str, opening: bool) -> &'static str {
    let trap = name.ends_with("trapdoor");
    let sounds = match (name.split('_').next().unwrap_or(""), trap) {
        ("iron", true) => ["open.iron_trapdoor", "close.iron_trapdoor"],
        ("iron", false) => ["open.iron_door", "close.iron_door"],
        ("bamboo", true) => ["open.bamboo_wood_trapdoor", "close.bamboo_wood_trapdoor"],
        ("bamboo", false) => ["open.bamboo_wood_door", "close.bamboo_wood_door"],
        ("cherry", true) => ["open.cherry_wood_trapdoor", "close.cherry_wood_trapdoor"],
        ("cherry", false) => ["open.cherry_wood_door", "close.cherry_wood_door"],
        ("warped" | "crimson", true) => ["open.nether_wood_trapdoor", "close.nether_wood_trapdoor"],
        ("warped" | "crimson", false) => ["open.nether_wood_door", "close.nether_wood_door"],
        _ if name.contains("copper") => ["random.door_open", "random.door_close"],
        (_, true) => ["open.wooden_trapdoor", "close.wooden_trapdoor"],
        (_, false) => ["open.wooden_door", "close.wooden_door"],
    };
    sounds[usize::from(!opening)]
}

fn place_special(surface: &str, held: &str, target: Pos, face: u8, yaw: f32) -> Option<Use> {
    use Cost::*;
    let (block, cost, sound) = match held {
        "water_bucket" => ("water", Exchange("bucket"), "bucket.empty.water"),
        "lava_bucket" => ("lava", Exchange("bucket"), "bucket.empty.lava"),
        "powder_snow_bucket" => (
            "powder_snow",
            Exchange("bucket"),
            "bucket.empty.powder_snow",
        ),
        "cocoa_beans"
            if face >= 2
                && matches!(
                    surface,
                    "jungle_log" | "jungle_wood" | "stripped_jungle_log" | "stripped_jungle_wood"
                ) =>
        {
            ("cocoa", Consume, "place")
        }
        "flint_and_steel" => ("fire", Wear, "ignite"),
        "fire_charge" => ("fire", Consume, "ignite"),
        _ if face != 1 => return None,
        "brewing_stand" => ("brewing_stand", Consume, "place"),
        "redstone" => ("redstone_wire", Consume, "place"),
        "repeater" => ("unpowered_repeater", Consume, "place"),
        "comparator" => ("unpowered_comparator", Consume, "place"),
        "nether_wart" if surface == "soul_sand" => ("nether_wart", Consume, "place"),
        "sweet_berries"
            if matches!(
                surface,
                "dirt" | "grass_block" | "coarse_dirt" | "podzol" | "farmland" | "moss_block"
            ) =>
        {
            ("sweet_berry_bush", Consume, "place")
        }
        "cake" | "cauldron" | "campfire" | "soul_campfire" => (held, Consume, "place"),
        _ if held.ends_with("_door") => (held, Consume, "place"),
        _ if surface == "farmland" => (
            match held {
                "wheat_seeds" => "wheat",
                "carrot" => "carrots",
                "potato" => "potatoes",
                "beetroot_seeds" => "beetroot",
                "melon_seeds" => "melon_stem",
                "pumpkin_seeds" => "pumpkin_stem",
                "torchflower_seeds" => "torchflower_crop",
                _ => return None,
            },
            Consume,
            "place",
        ),
        _ => return None,
    };
    let mut id = states::orient(first(block)?, face, 0., yaw);
    if block == "cocoa" {
        id = set(id, "direction", [0, 0, 0, 2, 3, 1][face as usize])?;
    }
    let mut action = Use::new(target, AIR, id, cost, sound);
    if let Some((other, upper)) = states::door_partner(target, id) {
        action.edits.push((other, AIR, upper));
    }
    Some(action)
}

fn neighbors([x, y, z]: Pos) -> [Pos; 6] {
    [
        [x, y - 1, z],
        [x, y + 1, z],
        [x - 1, y, z],
        [x + 1, y, z],
        [x, y, z - 1],
        [x, y, z + 1],
    ]
}

fn concrete(name: &str) -> Option<i32> {
    let base = name.strip_suffix("_powder")?;
    if !base.ends_with("_concrete") {
        return None;
    }
    Item::by_name(base)
        .filter(|b| b.block != 0)
        .map(|b| b.block as i32)
}

// BlockSponge::performWaterAbsorb. Plan the bounded flood fill before
// checking protection on every affected cell and consuming the sponge.
fn absorb(game: &Game, pos: Pos) -> Option<Use> {
    use std::collections::{HashSet, VecDeque};
    let wet = Item::by_name("wet_sponge")?.block as i32;
    if wet == 0 {
        return None;
    }
    let mut edit = Use::new(pos, AIR, wet, Cost::Consume, "place");
    let mut queue = VecDeque::from([(pos, 0)]);
    let mut visited = HashSet::from([pos]);
    while let Some((at, depth)) = queue.pop_front() {
        for p in neighbors(at) {
            if !visited.insert(p) {
                continue;
            }
            let old = game.terrain.get(p);
            if states::name(old) != Some("water") {
                continue;
            }
            edit.edits.push((p, old, AIR));
            if edit.edits.len() == 65 {
                return Some(edit);
            }
            if depth < 6 {
                queue.push_back((p, depth + 1));
            }
        }
    }
    (edit.edits.len() > 1).then_some(edit)
}

fn use_in_air_space(
    game: &Game,
    surface: &str,
    held: &str,
    target: Pos,
    face: u8,
    yaw: f32,
) -> Option<Use> {
    if held == "sugar_cane" && face == 1 {
        let [x, y, z] = target;
        let base = [x, y - 1, z];
        if surface == "reeds"
            || (matches!(
                surface,
                "dirt" | "grass_block" | "coarse_dirt" | "podzol" | "sand" | "red_sand" | "mud"
            ) && crate::bedrock::fluids::adjacent(base)[2..]
                .iter()
                .any(|&p| states::name(game.terrain.get(p)) == Some("water")))
        {
            return Some(Use::new(
                target,
                AIR,
                first("reeds")?,
                Cost::Consume,
                "place",
            ));
        }
        return None;
    }
    if held == "sponge" {
        return absorb(game, target);
    }
    if let Some(hard) = concrete(held) {
        if neighbors(target)[1..]
            .iter()
            .any(|p| states::name(game.terrain.get(*p)) == Some("water"))
        {
            return Some(Use::new(target, AIR, hard, Cost::Consume, "place"));
        }
    }
    let mut use_item = place_special(surface, held, target, face, yaw)?;
    let lower = use_item.edits[0].2;
    if get(lower, "door_hinge_bit").is_some() {
        let lower = states::door_hinge(&game.terrain, target, lower, yaw);
        use_item.edits[0].2 = lower;
        use_item.edits[1].2 = states::door_partner(target, lower)?.1;
    }
    if held == "water_bucket" {
        for p in neighbors(target) {
            let id = game.terrain.get(p);
            if states::name(id) == Some("lava") && p[1] <= target[1] {
                use_item
                    .edits
                    .push((p, id, crate::bedrock::fluids::cooled(id)));
            } else if p[1] <= target[1] {
                if let Some(hard) = Item::by_block(id).and_then(|(_, name)| concrete(name)) {
                    use_item.edits.push((p, id, hard));
                }
            }
        }
    }
    Some(use_item)
}

impl Slot {
    pub(in crate::bedrock) fn activate(
        &mut self,
        game: &Game,
        pos: Pos,
        target: Pos,
        face: u8,
        occupied: bool,
        out: &mut Vec<Packet>,
    ) -> bool {
        if self.dead || !matches!(self.mode, GameMode::Survival | GameMode::Creative) {
            return false;
        }
        let old = game.terrain.get(pos);
        if old == AIR {
            return false;
        }
        let hand = self.inventory.hand();
        let held = hand.stack.item.identifier().unwrap_or("");
        if self.use_actor_item(game, pos, target, face) {
            out.push(game.terrain.update(pos));
            return true;
        }
        let name = states::name(old)
            .or_else(|| Item::by_block(old).map(|v| v.1))
            .unwrap_or("");
        if name == "mob_spawner" && held.ends_with("_spawn_egg") {
            if game.allow_block(self, pos, old, true) && game.configure_spawner(pos, held) {
                if self.mode == GameMode::Survival {
                    Arc::make_mut(&mut self.inventory).consume_held();
                    self.inventory_dirty = true;
                }
                self.cancel_mining();
            }
            out.push(self.inventory.slot_packet(hand.slot as usize));
            return true;
        }
        let mut action = on_block(self, game, pos, old, name, held, face);
        let previous = game.terrain.get(target);
        let pouring = matches!(held, "water_bucket" | "lava_bucket");
        if action.is_none() && pouring && crate::bedrock::fluids::liquid(previous).is_some() {
            let fluid = states::name(previous).unwrap();
            if held.strip_suffix("_bucket") == Some(fluid) {
                if crate::bedrock::fluids::depth(previous) > 0 {
                    action =
                        use_in_air_space(game, name, held, target, face, self.pose.rotation[1]);
                    if let Some(edit) = &mut action {
                        edit.edits[0].1 = previous;
                    }
                }
            } else {
                action = on_block(self, game, target, previous, fluid, held, face);
            }
        }
        let wet_egg =
            held.ends_with("_spawn_egg") && crate::bedrock::fluids::liquid(previous).is_some();
        if action.is_none() && (!occupied || pouring) && (previous == AIR || wet_egg) {
            if matches!(
                held,
                "cow_spawn_egg"
                    | "pig_spawn_egg"
                    | "sheep_spawn_egg"
                    | "chicken_spawn_egg"
                    | "zombie_spawn_egg"
                    | "husk_spawn_egg"
                    | "spider_spawn_egg"
                    | "skeleton_spawn_egg"
                    | "stray_spawn_egg"
                    | "creeper_spawn_egg"
                    | "cave_spider_spawn_egg"
                    | "drowned_spawn_egg"
            ) {
                if game.allow_block(self, target, old, true) && game.spawn_egg(held, target) {
                    if self.mode == GameMode::Survival {
                        Arc::make_mut(&mut self.inventory).consume_held();
                        self.inventory_dirty = true;
                    }
                    self.cancel_mining();
                }
                out.push(self.inventory.slot_packet(hand.slot as usize));
                return true;
            }
            if previous == AIR {
                action = use_in_air_space(game, name, held, target, face, self.pose.rotation[1]);
            }
        }
        let Some(action) = action else {
            return false;
        };
        if !self.commit_use(game, &action) {
            for &(at, _, _) in &action.edits {
                out.push(game.terrain.update(at));
            }
        }
        out.push(self.inventory.slot_packet(hand.slot as usize));
        true
    }
    fn commit_use(&mut self, game: &Game, action: &Use) -> bool {
        let finite = self.mode == GameMode::Survival;
        let mut inventory = None;
        if let Cost::Exchange(residue) = action.cost {
            let Some(item) = Item::by_name(residue) else {
                return false;
            };
            if finite {
                let mut copy = (*self.inventory).clone();
                if !copy.eat(Some(item)) {
                    return false;
                }
                inventory = Some(Arc::new(copy));
            }
        }
        for &(pos, old, new) in &action.edits {
            if !(-64..320).contains(&pos[1])
                || (old == AIR && game.animals.occupies(pos, new))
                || (old != AIR && !game.allow_block(self, pos, old, false))
                || (new != AIR && !game.allow_block(self, pos, new, true))
            {
                return false;
            }
        }
        let (pos, old, new) = action.edits[0];
        let center = pos.map(|n| n as f32 + 0.5);
        let apply = || {
            if old == new {
                game.terrain.get(pos) == old
            } else {
                game.terrain.change_all(&action.edits)
            }
        };
        let ok = if let Some(stack) = &action.drop {
            game.spawn_loot(center, std::slice::from_ref(stack), 0, apply)
        } else {
            apply()
        };
        if !ok {
            return false;
        }
        self.cancel_mining();
        match action.cost {
            Cost::Bite => self.vitals.feed(2, 0.4),
            Cost::Consume if finite => {
                Arc::make_mut(&mut self.inventory).consume_held();
                self.inventory_dirty = true;
            }
            Cost::Wear if finite => self.wear_tool(game, false),
            Cost::Exchange(_) if finite => {
                self.inventory = inventory.unwrap();
                self.inventory_dirty = true;
            }
            _ => {}
        }
        game.emit(
            center,
            if number(old, "open_bit") != number(new, "open_bit")
                && states::name(old).is_some_and(|s| s.ends_with("door"))
            {
                Event::Play(action.sound)
            } else {
                Event::Sound(action.sound)
            },
            if action.sound == "place" { new } else { -1 },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{
        inventory::{Change, Inventory},
        Player,
    };
    use crate::config::Settings;

    fn play(check: impl FnOnce(&Game, &mut Slot)) -> anyhow::Result<()> {
        let game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        let player = Arc::new(Player {
            name: "Tester".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        let mut players = game.players.lock().unwrap();
        check(&game, players.get_mut(&player.uuid).unwrap());
        Ok(())
    }
    fn give(slot: &mut Slot, name: &str, count: u16) {
        let mut inv = Inventory::default();
        inv.apply_command(Change::Give(Item::by_name(name).unwrap(), count))
            .unwrap();
        slot.inventory = Arc::new(inv);
    }
    fn click(slot: &mut Slot, game: &Game, at: Pos) -> bool {
        let [x, y, z] = at;
        slot.activate(game, at, [x, y + 1, z], 1, false, &mut vec![])
    }

    #[test]
    fn switches_keep_the_clicked_face_through_activation_and_release() -> anyhow::Result<()> {
        play(|game, player| {
            let pos = [1, 4, 1];
            for (face, yaw, direction) in [
                (0, 0., "down_north_south"),
                (0, -90., "down_east_west"),
                (1, 180., "up_north_south"),
                (1, 90., "up_east_west"),
                (2, 90., "north"),
                (3, 0., "south"),
                (4, 180., "west"),
                (5, -90., "east"),
            ] {
                let orient = |name| {
                    states::orient(Item::by_name(name).unwrap().block as i32, face, 0.5, yaw)
                };
                let lever = orient("lever");
                assert_eq!(states::get(lever, "lever_direction"), Some(direction));
                assert!(game.terrain.change(pos, AIR, lever));
                assert!(click(player, game, pos));
                assert_eq!(game.terrain.get(pos), set(lever, "open_bit", 1).unwrap());
                assert!(click(player, game, pos));
                assert!(game.terrain.change(pos, lever, AIR));
                for (name, ticks) in [
                    ("wooden_button", 30),
                    ("stone_button", 20),
                    ("cherry_button", 30),
                ] {
                    let button = orient(name);
                    assert_eq!(number(button, "facing_direction"), Some(face));
                    assert!(game.terrain.change(pos, AIR, button));
                    assert!(click(player, game, pos));
                    assert_eq!(
                        game.terrain.get(pos),
                        set(button, "button_pressed_bit", 1).unwrap()
                    );
                    for _ in 0..ticks {
                        game.tick_blocks(std::iter::empty());
                    }
                    assert!(game.terrain.change(pos, button, AIR));
                }
            }
        })
    }

    #[test]
    fn compost_crops_and_cake() -> anyhow::Result<()> {
        play(|g, s| {
            let pos = [1, 4, 1];
            let above = [1, 5, 1];
            assert_eq!(COMPOST.len(), 114);
            assert!(g.terrain.change(pos, AIR, first("composter").unwrap()));
            give(s, "pumpkin_pie", 8);
            for level in 1..=8 {
                assert!(click(s, g, pos));
                assert_eq!(
                    number(g.terrain.get(pos), "composter_fill_level"),
                    Some(level)
                );
            }
            assert_eq!(s.inventory.hand().stack.count, 0);
            assert!(click(s, g, pos));
            assert_eq!(g.drops.count(), 1);
            assert_eq!(g.terrain.get(pos), first("composter").unwrap());
            assert!(g
                .terrain
                .change(pos, g.terrain.get(pos), first("farmland").unwrap()));
            for (seed, crop) in [
                ("wheat_seeds", "wheat"),
                ("carrot", "carrots"),
                ("potato", "potatoes"),
                ("beetroot_seeds", "beetroot"),
                ("sweet_berries", "sweet_berry_bush"),
            ] {
                give(s, seed, 1);
                assert!(click(s, g, pos));
                assert_eq!(states::name(g.terrain.get(above)), Some(crop));
                give(s, "bone_meal", 5);
                for _ in 0..4 {
                    if simulation::grow(g.terrain.get(above), 1).is_none() {
                        break;
                    }
                    assert!(click(s, g, above));
                }
                assert!(simulation::grow(g.terrain.get(above), 1).is_none());
                if crop == "sweet_berry_bush" {
                    assert!(click(s, g, above));
                    assert_eq!(number(g.terrain.get(above), "growth"), Some(1));
                    assert_eq!(g.drops.count(), 2);
                }
                assert!(g.terrain.remove_block(above, g.terrain.get(above)));
            }
            give(s, "cake", 1);
            assert!(click(s, g, pos));
            assert!(!click(s, g, above));
            s.vitals.food_level = 4;
            for _ in 0..7 {
                assert!(click(s, g, above));
            }
            assert_eq!(s.vitals.food_level, 18);
            assert_eq!(g.terrain.get(above), AIR);
        })
    }
    #[test]
    fn bucket_cauldron_and_inventory_capacity() -> anyhow::Result<()> {
        play(|g, s| {
            let pos = [1, 4, 1];
            give(s, "cauldron", 1);
            assert!(click(s, g, [1, 3, 1]));
            give(s, "water_bucket", 1);
            assert!(click(s, g, pos));
            assert_eq!(
                s.inventory.hand().stack.item,
                Item::by_name("bucket").unwrap()
            );
            assert_eq!(number(g.terrain.get(pos), "fill_level"), Some(6));
            give(s, "glass_bottle", 64);
            Arc::make_mut(&mut s.inventory)
                .apply_command(Change::Give(Item::by_name("dirt").unwrap(), 35 * 64))
                .unwrap();
            assert!(click(s, g, pos));
            assert_eq!(s.inventory.hand().stack.count, 64);
            assert_eq!(number(g.terrain.get(pos), "fill_level"), Some(6));
            give(s, "glass_bottle", 1);
            assert!(click(s, g, pos));
            assert_eq!(
                s.inventory.hand().stack.item,
                Item::by_name("water_potion").unwrap()
            );
            assert_eq!(number(g.terrain.get(pos), "fill_level"), Some(4));
            assert!(click(s, g, pos));
            assert_eq!(number(g.terrain.get(pos), "fill_level"), Some(6));
            give(s, "bucket", 1);
            assert!(click(s, g, pos));
            assert!(click(s, g, [2, 3, 1]));
            assert_eq!(states::name(g.terrain.get([2, 4, 1])), Some("water"));
            assert!(click(s, g, [2, 4, 1]));
            assert_eq!(g.terrain.get([2, 4, 1]), AIR);
            assert_eq!(
                s.inventory.hand().stack.item,
                Item::by_name("water_bucket").unwrap()
            );
        })
    }

    #[test]
    fn sponge_limit_and_concrete_on_contact() -> anyhow::Result<()> {
        play(|g, s| {
            let water = first("water").unwrap();
            let mut count = 0;
            for x in -3..=3 {
                for z in -3..=3 {
                    for y in 4..=5 {
                        if [x, y, z] != [0, 4, 0] {
                            assert!(g.terrain.change([x, y, z], AIR, water));
                            count += 1;
                        }
                    }
                }
            }
            give(s, "sponge", 1);
            assert!(click(s, g, [0, 3, 0]));
            assert_eq!(
                Item::by_block(g.terrain.get([0, 4, 0])).unwrap().1,
                "wet_sponge"
            );
            for x in -3..=3 {
                for z in -3..=3 {
                    for y in 4..=5 {
                        if g.terrain.get([x, y, z]) == water {
                            count -= 1;
                        }
                    }
                }
            }
            assert_eq!(count, 64);
            assert!(g.terrain.change([8, 4, 0], AIR, water));
            give(s, "red_concrete_powder", 1);
            assert!(click(s, g, [7, 3, 0]));
            assert_eq!(
                Item::by_block(g.terrain.get([7, 4, 0])).unwrap().1,
                "red_concrete"
            );
        })
    }

    #[test]
    fn bucket_collects_only_sources_and_can_replace_a_stream() -> anyhow::Result<()> {
        play(|g, s| {
            let pos = [1, 4, 1];
            let water = first("water").unwrap();
            let stream = set(water, "liquid_depth", 3).unwrap();
            assert!(g.terrain.change(pos, AIR, stream));
            give(s, "bucket", 1);
            assert!(!click(s, g, pos));
            assert_eq!(g.terrain.get(pos), stream);
            give(s, "water_bucket", 1);
            assert!(click(s, g, [1, 3, 1]));
            assert_eq!(g.terrain.get(pos), water);
            assert_eq!(
                s.inventory.hand().stack.item,
                Item::by_name("bucket").unwrap()
            );
            assert!(click(s, g, pos));
            assert_eq!(g.terrain.get(pos), AIR);
        })
    }

    #[test]
    fn doors_and_trapdoors_follow_all_four_yaw_quadrants() -> anyhow::Result<()> {
        play(|g, s| {
            let pos = [2, 4, 0];
            for (yaw, door, trap) in [
                (0., "west", 3),
                (90., "north", 0),
                (180., "east", 2),
                (-90., "south", 1),
            ] {
                s.pose.rotation[1] = yaw;
                give(s, "cherry_door", 1);
                assert!(click(s, g, [2, 3, 0]));
                let lower = g.terrain.get(pos);
                for p in [pos, [2, 5, 0]] {
                    assert_eq!(
                        get(g.terrain.get(p), "minecraft:cardinal_direction"),
                        Some(door)
                    );
                }
                assert!(click(s, g, [2, 5, 0]));
                assert_eq!(number(g.terrain.get(pos), "open_bit"), Some(1));
                assert!(click(s, g, pos));
                assert!(g.terrain.remove_block(pos, lower));
                for (face, hit, top) in [(1, 1., 0), (0, 0., 1), (4, 0.7, 1), (5, 0.2, 0)] {
                    let id = states::orient(first("cherry_trapdoor").unwrap(), face, hit, yaw);
                    assert_eq!(number(id, "direction"), Some(trap));
                    assert_eq!(number(id, "upside_down_bit"), Some(top));
                    assert!(g.terrain.change(pos, AIR, id));
                    assert!(click(s, g, pos));
                    assert_eq!(number(g.terrain.get(pos), "direction"), Some(trap));
                    assert!(click(s, g, pos));
                    assert!(g.terrain.remove_block(pos, id));
                }
            }
            s.pose.rotation[1] = 0.;
            give(s, "wooden_door", 2);
            assert!(click(s, g, [2, 3, 0]));
            assert!(click(s, g, [1, 3, 0]));
            for h in [4, 5] {
                assert_eq!(number(g.terrain.get([1, h, 0]), "door_hinge_bit"), Some(1));
                assert_eq!(number(g.terrain.get([2, h, 0]), "door_hinge_bit"), Some(0));
            }
        })
    }

    #[test]
    fn doors_slabs_candles_pumpkins_and_eggs() -> anyhow::Result<()> {
        play(|g, s| {
            let pos = [1, 4, 1];
            let top = [1, 5, 1];
            let stone = Item::by_name("stone").unwrap().block as i32;
            assert!(g.terrain.change(top, AIR, stone));
            give(s, "wooden_door", 1);
            assert!(click(s, g, [1, 3, 1]));
            assert_eq!(s.inventory.hand().stack.count, 1);
            assert_eq!(g.terrain.get(pos), AIR);
            assert!(g.terrain.remove_block(top, stone));
            assert!(click(s, g, [1, 3, 1]));
            assert!(click(s, g, top));
            for p in [pos, top] {
                assert_eq!(number(g.terrain.get(p), "open_bit"), Some(1));
            }
            assert!(g.terrain.remove_block(top, g.terrain.get(top)));
            assert_eq!(g.terrain.get(pos), AIR);
            for (name, after) in [("oak_slab", "oak_double_slab"), ("candle", "candle")] {
                give(s, name, 1);
                assert!(g.terrain.change(pos, AIR, first(name).unwrap()));
                assert!(click(s, g, pos));
                assert_eq!(states::name(g.terrain.get(pos)), Some(after));
                if name == "candle" {
                    give(s, "flint_and_steel", 1);
                    assert!(click(s, g, pos));
                    assert_eq!(number(g.terrain.get(pos), "lit"), Some(1));
                    assert_eq!(number(g.terrain.get(pos), "candles"), Some(1));
                    assert_ne!(
                        s.inventory.hand().stack.item,
                        Item::by_name("flint_and_steel").unwrap()
                    );
                }
                assert!(g.terrain.remove_block(pos, g.terrain.get(pos)));
            }
            assert!(g.terrain.change(pos, AIR, first("pumpkin").unwrap()));
            give(s, "shears", 1);
            assert!(click(s, g, pos));
            assert_eq!(states::name(g.terrain.get(pos)), Some("carved_pumpkin"));
            assert_eq!(g.drops.count(), 1);
            for (i, egg) in ["cow_spawn_egg", "pig_spawn_egg", "sheep_spawn_egg"]
                .into_iter()
                .enumerate()
            {
                give(s, egg, 1);
                let x = i as i32 * 3 + 4;
                assert!(click(s, g, [x, 3, 1]));
                assert_eq!(s.inventory.hand().stack.count, 0);
                assert!(g.animals.occupies([x, 4, 1], stone));
            }
        })
    }
}
