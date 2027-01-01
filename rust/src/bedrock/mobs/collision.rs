//! Physical occupancy for mob movement and route planning. A liquid can
//! be entered, but must not serve as ground for a walking waypoint.
use crate::bedrock::terrain;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Solid,
    Empty,
    Liquid,
    Tall,
}

fn classify(name: &str, open: bool) -> Shape {
    if name.ends_with("fence_gate") {
        return if open { Shape::Empty } else { Shape::Tall };
    }
    if name.ends_with("_fence") || name.ends_with("_wall") {
        return Shape::Tall;
    }
    if matches!(name, "water" | "flowing_water" | "lava" | "flowing_lava") {
        return Shape::Liquid;
    }
    if matches!(
        name,
        "air"
            | "fire"
            | "soul_fire"
            | "web"
            | "powder_snow"
            | "light_block"
            | "torch"
            | "redstone_wire"
            | "trip_wire"
            | "tripwire_hook"
            | "lever"
            | "rail"
            | "standing_sign"
            | "wall_sign"
            | "standing_banner"
            | "wall_banner"
            | "short_grass"
            | "tall_grass"
            | "short_dry_grass"
            | "tall_dry_grass"
            | "fern"
            | "large_fern"
            | "bush"
            | "deadbush"
            | "firefly_bush"
            | "sweet_berry_bush"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "wither_rose"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "pitcher_plant"
            | "torchflower"
            | "pink_petals"
            | "wildflowers"
            | "leaf_litter"
            | "cactus_flower"
            | "open_eyeblossom"
            | "closed_eyeblossom"
            | "spore_blossom"
            | "brown_mushroom"
            | "red_mushroom"
            | "crimson_fungus"
            | "warped_fungus"
            | "crimson_roots"
            | "warped_roots"
            | "nether_sprouts"
            | "hanging_roots"
            | "vine"
            | "weeping_vines"
            | "twisting_vines"
            | "pale_hanging_moss"
            | "glow_lichen"
            | "sculk_vein"
            | "seagrass"
            | "kelp"
            | "small_dripleaf_block"
            | "reeds"
            | "mangrove_propagule"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroot"
            | "melon_stem"
            | "pumpkin_stem"
            | "nether_wart"
            | "torchflower_crop"
            | "pitcher_crop"
    ) || name.starts_with("colored_torch_")
        || name.starts_with("cave_vines")
        || [
            "_torch",
            "_sapling",
            "_tulip",
            "_rail",
            "_button",
            "_pressure_plate",
            "_standing_sign",
            "_wall_sign",
            "_coral",
            "_coral_fan",
            "_coral_wall_fan",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        return Shape::Empty;
    }
    Shape::Solid
}

static SHAPES: LazyLock<Vec<Shape>> = LazyLock::new(|| {
    let mut shapes = Vec::new();
    terrain::visit_states(|id, name, open| {
        let index = id as usize;
        if index >= shapes.len() {
            shapes.resize(index + 1, Shape::Solid);
        }
        shapes[index] = classify(name, open);
    })
    .expect("invalid bundled block palette");
    shapes
});

pub(in crate::bedrock) fn prepare() {
    LazyLock::force(&SHAPES);
}

fn shape(id: i32) -> Shape {
    SHAPES.get(id as usize).copied().unwrap_or(Shape::Solid)
}

pub(super) fn empty(id: i32) -> bool {
    shape(id) == Shape::Empty
}

pub(in crate::bedrock) fn passable(id: i32) -> bool {
    matches!(shape(id), Shape::Empty | Shape::Liquid)
}

pub(super) fn tall(id: i32) -> bool {
    shape(id) == Shape::Tall
}
