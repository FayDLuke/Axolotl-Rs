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
pub(super) fn variants(name: &str) -> &'static [i32] {
    PALETTE.ids.get(name).map(Vec::as_slice).unwrap_or_default()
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
        "powered_comparator" | "unpowered_comparator" => Item::by_name("comparator"),
        "daylight_detector_inverted" => Item::by_name("daylight_detector"),
        "piston_arm_collision" => return Some((Item::by_name("piston")?, "piston")),
        "sticky_piston_arm_collision" => {
            return Some((Item::by_name("sticky_piston")?, "sticky_piston"))
        }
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
        Some("grindstone") => {
            let (attachment, dir) = match face {
                0 => ("hanging", (quarter + 2) % 4),
                1 => ("standing", (quarter + 2) % 4),
                _ => ("side", [0, 0, 2, 0, 1, 3][face as usize]),
            };
            return set(id, "attachment", attachment)
                .and_then(|v| set(v, "direction", dir))
                .unwrap_or(id);
        }
        Some(n) if n.ends_with("chest") || n == "stonecutter_block" => {
            return set(
                id,
                "minecraft:cardinal_direction",
                ["north", "east", "south", "west"][quarter],
            )
            .unwrap_or(id)
        }
        Some("hopper") => {
            return set(id, "facing_direction", [0, 0, 3, 2, 5, 4][face as usize]).unwrap_or(id)
        }
        Some("barrel" | "dispenser" | "dropper") => {
            return set(id, "facing_direction", [2, 5, 3, 4][quarter]).unwrap_or(id)
        }
        Some(
            "smoker" | "furnace" | "blast_furnace" | "unpowered_repeater" | "unpowered_comparator",
        ) => {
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

// PNX BlockObserver and BlockPistonBase use the player's eye height when
// placing directly above or below them. Horizontal piston indices are reversed.
pub(super) fn orient_from(
    id: i32,
    face: u8,
    hit_y: f32,
    eye: super::Pose,
    target: super::Pos,
) -> i32 {
    let [x, y, z] = eye.position;
    let near =
        (x.floor() as i32).abs_diff(target[0]) <= 1 && (z.floor() as i32).abs_diff(target[2]) <= 1;
    let high = near && y - target[1] as f32 > 2.;
    let low = near && y < target[1] as f32;
    let yaw = eye.rotation[1];
    let q = quadrant(yaw);
    match name(id) {
        Some("piston" | "sticky_piston") => {
            let direction = if high {
                1
            } else if low {
                0
            } else {
                [3, 4, 2, 5][q]
            };
            set(id, "facing_direction", direction).unwrap_or(id)
        }
        Some("observer") => {
            let direction = if high {
                "down"
            } else if low {
                "up"
            } else {
                ["south", "west", "north", "east"][q]
            };
            set(id, "minecraft:facing_direction", direction).unwrap_or(id)
        }
        Some("dropper" | "dispenser" | "barrel") if high || low => {
            set(id, "facing_direction", u8::from(high)).unwrap_or(id)
        }
        _ => orient(id, face, hit_y, yaw),
    }
}
pub(super) fn watched(pos: super::Pos, id: i32) -> Option<super::Pos> {
    let direction = get(id, "minecraft:facing_direction")?;
    let index = ["down", "up", "west", "east", "north", "south"]
        .iter()
        .position(|s| *s == direction)?;
    Some(super::fluids::adjacent(pos)[index])
}
pub(super) fn piston_pair(pos: super::Pos, id: i32) -> Option<(super::Pos, i32)> {
    let (peer, head) = match name(id)? {
        "piston" => ("piston_arm_collision", false),
        "sticky_piston" => ("sticky_piston_arm_collision", false),
        "piston_arm_collision" => ("piston", true),
        "sticky_piston_arm_collision" => ("sticky_piston", true),
        _ => return None,
    };
    let index = [0, 1, 5, 4, 3, 2][number(id, "facing_direction")? as usize];
    Some((
        super::fluids::adjacent(pos)[index ^ usize::from(head)],
        counterpart(id, peer)?,
    ))
}
