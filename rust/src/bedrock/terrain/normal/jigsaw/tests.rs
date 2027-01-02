use super::super::Generator;
use super::*;
use fastnbt::{ByteArray, IntArray, Value};
use flate2::{write::GzEncoder, Compression};
use std::io::Write;

const DIAMOND: i32 = 1460042000;
const GOLD: i32 = 1549804739;
fn object(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Compound(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}
fn piece(length: i32, face: i32, final_state: i32) -> Value {
    let mut blocks = vec![1; length as usize];
    blocks[length as usize - 1] = 2;
    let socket = object([
        (
            "pos",
            Value::IntArray(IntArray::new(vec![length - 1, 0, 0])),
        ),
        ("name", Value::String("test".into())),
        ("target", Value::String("minecraft:test".into())),
        (
            "pool",
            Value::String("minecraft:village/common/well_bottoms".into()),
        ),
        ("final_state", Value::Int(final_state)),
    ]);
    object([(
        "object",
        object([
            ("size", Value::IntArray(IntArray::new(vec![length, 1, 1]))),
            (
                "palette",
                Value::List(vec![Value::Int(DIAMOND), Value::Int(face)]),
            ),
            ("blocks", Value::ByteArray(ByteArray::new(blocks))),
            ("jigsaw", Value::List(vec![socket])),
        ]),
    )])
}
// A strip with a single connector and a one-block child, no game templates.
pub(in crate::bedrock::terrain) fn fixture(state: i32) -> Vec<u8> {
    let rules = registry::Rules::load();
    let mut tree = Value::Compound(HashMap::new());
    for (style, pools) in &rules.pools {
        for name in &pools[&format!("village/{style}/town_centers")] {
            let mut node = &mut tree;
            for key in name.split('/') {
                let Value::Compound(map) = node else { panic!() };
                node = map
                    .entry(key.to_string())
                    .or_insert_with(|| Value::Compound(HashMap::new()));
            }
            *node = piece(20, 2133103017, state);
        }
    }
    let Value::Compound(root) = &mut tree else {
        panic!()
    };
    let Value::Compound(villages) = root.get_mut("village").unwrap() else {
        panic!()
    };
    villages.insert(
        "common".into(),
        object([("well_bottom", piece(1, 299901762, GOLD))]),
    );
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&fastnbt::to_bytes(&tree).unwrap())
        .unwrap();
    encoder.finish().unwrap()
}
#[test]
fn jigsaw_legacy_palette_and_checked_input() {
    let rules = registry::Rules::load();
    assert_eq!(rules.pools.values().map(HashMap::len).sum::<usize>(), 71);
    assert_eq!(rules.states[&1848427078].blocks[0], block("glass_pane"));
    assert_eq!(rules.states[&-604749536].blocks[0], AIR as u16);
    assert!(Villages::parse(b"oops").is_err());
    assert!(Villages::parse(&fixture(1234567)).is_err());
}
#[test]
fn jigsaw_connects_both_faces_on_all_turns() {
    let data = fixture(DIAMOND);
    let v = Villages::parse(&data).unwrap();
    let mut turns = HashSet::new();
    for seed in 0..32 {
        let plan = v.assemble((-3, -5), 1, Mt::bedrock(seed));
        assert_eq!(plan.len(), 2);
        let root = &plan[0];
        turns.insert(root.turn);
        let socket = root.at([19, 0, 0]);
        let dir = SIDE[rotate_face(5, root.turn)];
        assert_eq!(plan[1].origin, std::array::from_fn(|i| socket[i] + dir[i]));
    }
    assert_eq!(turns.len(), 4);
}
#[test]
fn jigsaw_world_spans_chunks_in_either_order() {
    let data = fixture(DIAMOND);
    let world = || Generator::with_villages(1977, Villages::parse(&data).unwrap());
    let g = world();
    let keys = [(4, 1), (3, 1), (4, 0), (5, 1), (4, 2)];
    let chunks = keys.map(|key| g.chunk(key));
    let count = |id| {
        chunks
            .iter()
            .flat_map(|c| &c.blocks)
            .filter(|&&v| v == id)
            .count()
    };
    assert_eq!(count(block("diamond_block")), 20);
    assert_eq!(count(block("gold_block")), 1);
    let other = world();
    for (key, c) in keys.into_iter().zip(chunks).rev() {
        assert_eq!(other.chunk(key).blocks, c.blocks);
    }
}

#[test]
fn jigsaw_parent_allows_void_but_not_overwrites() {
    let villages = Villages::parse(&fixture(DIAMOND)).unwrap();
    let mut parts = villages.assemble((0, 0), 1, Mt::bedrock(0));
    let mut child = parts.pop().unwrap();
    let parent = &parts[0];
    assert!(!child.overlaps_parent(parent));
    child.origin = parent.at([3, 0, 0]);
    assert!(child.overlaps_parent(parent));
    let mut parent = parts.pop().unwrap();
    drop(villages);
    Arc::get_mut(&mut parent.template).unwrap().blocks[3] = 0;
    assert!(!child.overlaps_parent(&parent));
}

#[cfg(embedded_structures)]
#[test]
fn bundled_pnx_villages_connect_houses_and_roads() {
    let data = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/structures.nbt"
    ));
    let villages = Villages::parse(data).unwrap();
    assert_eq!(villages.pieces.len(), 483);
    for (biome, style) in [
        (1, "plains"),
        (2, "desert"),
        (35, "savanna"),
        (5, "taiga"),
        (12, "snowy"),
    ] {
        let plan = villages.assemble((4, 1), biome, Mt::bedrock(1977));
        assert!(plan.iter().any(|p| p.template.road), "{style} roads");
        let houses = format!("village/{style}/houses/");
        assert!(
            villages
                .pieces
                .iter()
                .any(|(path, t)| path.starts_with(&houses)
                    && plan.iter().any(|p| Arc::ptr_eq(&p.template, t))),
            "{style} houses"
        );
    }
    let g = Generator::with_villages(1977, villages);
    let center = g.chunk((4, 1));
    let registry = g.current.as_ref().unwrap().villages.as_ref().unwrap();
    let plans = registry.plans.lock().unwrap();
    let plan = &plans[&(4, 1)];
    assert!(Arc::ptr_eq(
        &plan[0].template,
        &registry.pieces["village/plains/town_centers/plains_meeting_point_2"]
    ));
    assert!(center.blocks.contains(&block("grass_path")));
    assert_eq!(center.ground[7 * 16 + 7], 69);
}
