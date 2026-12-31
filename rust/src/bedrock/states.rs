//! Canonical protocol states for blocks that change after placement. Only the
//! corresponding inventory item is returned to a player, never a raw state ID.
use super::inventory::Item;
use flate2::read::ZlibDecoder;
use std::{
    collections::{BTreeMap, HashMap},
    sync::LazyLock,
};

type Props = BTreeMap<String, String>;
struct Palette {
    entries: BTreeMap<i32, (String, Props)>,
    ids: HashMap<String, Vec<i32>>,
}
static PALETTE: LazyLock<Palette> = LazyLock::new(|| {
    let reader = ZlibDecoder::new(&include_bytes!("../../protocol/2259/variants.zlib")[..]);
    let entries: BTreeMap<i32, (String, Props)> = serde_json::from_reader(reader).unwrap();
    let mut ids = HashMap::<String, Vec<i32>>::new();
    for (&id, (name, _)) in &entries {
        ids.entry(name.clone()).or_default().push(id);
    }
    Palette { entries, ids }
});

pub(super) fn name(id: i32) -> Option<&'static str> {
    Some(PALETTE.entries.get(&id)?.0.as_str())
}
pub(super) fn first(name: &str) -> Option<i32> {
    PALETTE.ids.get(name)?.first().copied()
}
pub(super) fn get(id: i32, key: &str) -> Option<&'static str> {
    Some(PALETTE.entries.get(&id)?.1.get(key)?.as_str())
}
pub(super) fn number(id: i32, key: &str) -> Option<u8> {
    get(id, key)?.parse().ok()
}
pub(super) fn set(id: i32, key: &str, value: impl ToString) -> Option<i32> {
    let (name, props) = PALETTE.entries.get(&id)?;
    let mut wanted = props.clone();
    *wanted.get_mut(key)? = value.to_string();
    PALETTE
        .ids
        .get(name)?
        .iter()
        .copied()
        .find(|id| PALETTE.entries[id].1 == wanted)
}
pub(super) fn counterpart(id: i32, family: &str) -> Option<i32> {
    let props = &PALETTE.entries.get(&id)?.1;
    PALETTE
        .ids
        .get(family)?
        .iter()
        .copied()
        .find(|new| PALETTE.entries[new].1 == *props)
}
pub(super) fn item(id: i32) -> Option<(Item, &'static str)> {
    let name = name(id)?;
    let item = match name {
        "redstone_wire" => Item::by_name("redstone"),
        "powered_repeater" | "unpowered_repeater" => Item::by_name("repeater"),
        "unlit_redstone_torch" => Item::by_name("redstone_torch"),
        "lit_furnace" | "lit_blast_furnace" | "lit_smoker" | "lit_redstone_lamp" => {
            Item::by_name(&name[4..])
        }
        "wheat" => Item::by_name("wheat_seeds"),
        "carrots" => Item::by_name("carrot"),
        "potatoes" => Item::by_name("potato"),
        "beetroot" => Item::by_name("beetroot_seeds"),
        "sweet_berry_bush" => Item::by_name("sweet_berries"),
        "melon_stem" => Item::by_name("melon_seeds"),
        "pumpkin_stem" => Item::by_name("pumpkin_seeds"),
        "cocoa" => Item::by_name("cocoa_beans"),
        "torchflower_crop" => Item::by_name("torchflower_seeds"),
        "reeds" => Item::by_name("sugar_cane"),
        "water" | "lava" | "powder_snow" => None,
        _ if name.contains("double_") && name.ends_with("_slab") => {
            Item::by_name(&name.replace("double_", ""))
        }
        _ => Item::by_name(name),
    }?;
    Some((item, name))
}

fn quadrant(yaw: f32) -> usize {
    ((yaw / 90. + 0.5).floor() as i32).rem_euclid(4) as usize
}

pub(super) fn door_hinge(world: &super::Terrain, [x, y, z]: super::Pos, id: i32, yaw: f32) -> i32 {
    let (dx, dz) = [(1, 0), (0, 1), (-1, 0), (0, -1)][quadrant(yaw)];
    let left = world.get([x + dx, y, z + dz]);
    let right = world.get([x - dx, y, z - dz]);
    let solid = |block| {
        block != super::world::AIR
            && super::fluids::liquid(block).is_none()
            && get(block, "door_hinge_bit").is_none()
    };
    let hinged = name(left) == name(id) || (solid(right) && !solid(left));
    set(id, "door_hinge_bit", u8::from(hinged)).unwrap_or(id)
}

// The face selects the pillar axis. Horizontal stair direction is derived
// from the server's yaw, not a client-supplied runtime ID.
pub(super) fn orient(id: i32, face: u8, hit_y: f32, yaw: f32) -> i32 {
    let upper = face == 0 || (face > 1 && hit_y > 0.5);
    let quarter = quadrant(yaw);
    if get(id, "door_hinge_bit").is_some() {
        // Bedrock encodes a north-facing door as east (CommonProperties::doorProperties).
        return set(
            id,
            "minecraft:cardinal_direction",
            ["west", "north", "east", "south"][quarter],
        )
        .unwrap_or(id);
    }
    if get(id, "torch_facing_direction").is_some() {
        // Bedrock names the supporting face, opposite the flame.
        return set(
            id,
            "torch_facing_direction",
            ["unknown", "top", "south", "north", "east", "west"][face as usize],
        )
        .unwrap_or(id);
    }
    if get(id, "button_pressed_bit").is_some() {
        return set(id, "facing_direction", face).unwrap_or(id);
    }
    if get(id, "lever_direction").is_some() {
        // PowerNukkitX LeverDirection.forFacings uses yaw only on horizontal surfaces.
        let direction = match face {
            0 => ["down_north_south", "down_east_west"][quarter % 2],
            1 => ["up_north_south", "up_east_west"][quarter % 2],
            2 => "north",
            3 => "south",
            4 => "west",
            5 => "east",
            _ => return id,
        };
        return set(id, "lever_direction", direction).unwrap_or(id);
    }
    match name(id) {
        Some("hopper") => {
            return set(id, "facing_direction", [0, 0, 3, 2, 5, 4][face as usize]).unwrap_or(id)
        }
        Some("barrel" | "dispenser" | "dropper") => {
            return set(id, "facing_direction", [2, 5, 3, 4][quarter]).unwrap_or(id)
        }
        Some("smoker" | "furnace" | "blast_furnace" | "unpowered_repeater") => {
            return set(
                id,
                "minecraft:cardinal_direction",
                ["north", "east", "south", "west"][quarter],
            )
            .unwrap_or(id)
        }
        _ => {}
    }
    let mut result = id;
    if name(id).is_some_and(|n| n.ends_with("trapdoor")) {
        // PNX BlockTrapdoor places opposite to the player, in E/W/S/N order.
        result = set(id, "direction", [3, 0, 2, 1][quarter]).unwrap_or(id);
    }
    for (key, val) in [
        ("pillar_axis", ["y", "z", "x"][usize::from(face / 2)]),
        (
            "minecraft:vertical_half",
            if upper { "top" } else { "bottom" },
        ),
        ("upside_down_bit", if upper { "1" } else { "0" }),
        ("weirdo_direction", ["2", "1", "3", "0"][quarter]),
        (
            "minecraft:cardinal_direction",
            ["south", "west", "north", "east"][quarter],
        ),
    ] {
        if get(result, key).is_some() {
            result = set(result, key, val).unwrap_or(result);
        }
    }
    result
}

pub(super) fn door_partner([x, y, z]: super::Pos, id: i32) -> Option<(super::Pos, i32)> {
    let upper = number(id, "upper_block_bit")?;
    Some((
        [x, if upper == 1 { y - 1 } else { y + 1 }, z],
        set(id, "upper_block_bit", 1 - upper)?,
    ))
}
