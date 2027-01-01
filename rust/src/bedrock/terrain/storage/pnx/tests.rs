use super::*;
use crate::bedrock::states as registry;
use std::sync::Arc;

fn fixture(path: &Path, stair: i32, bad: bool) -> Result<()> {
    fs::create_dir(path)?;
    let mut env = Environment::new(0, 2);
    env.seed = -98765;
    env.spawn = [-1, 67, 5];
    let meta = level::Level::prepare(path, "example", true, level::NORMAL, &mut env, None)?;
    meta.create()?;
    let mut db = DB::open(path.join("db"), options(true))?;
    let states = states()?;
    let key = |suffix: &[u8]| super::super::key((-1, 0), suffix);
    db.put(&key(&[0x36]), &2i32.to_le_bytes())?;
    db.put(&super::super::key((0, 0), &[0x36]), &1i32.to_le_bytes())?;
    let mut biome = vec![0; 512];
    biome.extend([1, 35, 0, 0, 0]);
    biome.extend([255; 23]);
    db.put(&key(&[0x2b]), &biome)?;
    let mut data = vec![9, 2, 4, 4];
    // A stair at the east edge, then a chest, then hydrated wheat.
    let mut words = [0u32; 256];
    words[15 * 16 + 5] = 1 << 4;
    words[14 * 16 + 5] = 2 << 4;
    words[13 * 16 + 5] = 3 << 4;
    for word in words {
        data.extend(word.to_le_bytes());
    }
    data.extend(4i32.to_le_bytes());
    for id in [
        AIR,
        stair,
        registry::first("chest").unwrap(),
        registry::set(registry::first("wheat").unwrap(), "growth", 7).unwrap(),
    ] {
        let mut state = states[&id].clone();
        if bad && id == stair {
            let i = state.windows(10).position(|w| w == b"oak_stairs").unwrap();
            state[i] = b'X';
        }
        data.extend(state);
    }
    data.push(2);
    let mut water = [0u32; 128];
    water[(15 * 16 + 5) / 2] = 1 << 18;
    for word in water {
        data.extend(word.to_le_bytes());
    }
    data.extend(2i32.to_le_bytes());
    data.extend(&states[&AIR]);
    data.extend(&states[&registry::first("water").unwrap()]);
    db.put(&key(&[0x2f, 4]), &data)?;
    let mut tile = b"\x0a\0\0".to_vec();
    for (axis, val) in [(b'x', -2i32), (b'y', 66), (b'z', 5)] {
        tile.extend([3, 1, 0, axis]);
        tile.extend(val.to_le_bytes());
    }
    tile.extend(b"\x09\x05\0Items\x0a\x01\0\0\0\x01\x04\0Slot\x04\x01\x05\0Count\x03\x08\x04\0Name\x0f\0minecraft:bread\0\0");
    db.put(&key(&[0x31]), &tile)?;
    db.close()?;
    Ok(())
}

fn files(dir: &Path) -> Result<std::collections::BTreeMap<PathBuf, Vec<u8>>> {
    let mut out = std::collections::BTreeMap::new();
    for file in fs::read_dir(dir)? {
        let path = file?.path();
        if path.is_dir() {
            out.extend(files(&path)?);
        } else {
            out.insert(path.clone(), fs::read(path)?);
        }
    }
    Ok(out)
}

#[test]
fn pnx_roundtrip() -> Result<()> {
    let root = super::super::tests::Root::new()?;
    let source = root.0.join("source");
    let stair = registry::set(
        registry::first("oak_stairs").unwrap(),
        "weirdo_direction",
        3,
    )
    .unwrap();
    fixture(&source, stair, false)?;
    let original = files(&source)?;
    let pos = [-1, 66, 5];
    let chest = [-2, 66, 5];
    {
        let mut world = Terrain::default();
        world.attach_source(&root.0, "snapshot", false, Some(&source))?;
        assert_eq!(world.environment.lock().unwrap().seed, -98765);
        assert_eq!(world.get(pos), stair);
        for y in [-64, 66, 319] {
            assert_eq!(world.biome_at([-3, y, 5]), 35);
        }
        assert_eq!(registry::number(world.get([-3, 66, 5]), "growth"), Some(7));
        let boundary = world.pnx.as_ref().unwrap().barrier;
        assert_eq!(world.get([0, 66, 5]), boundary);
        assert!(world.chunk(-1, 0).0.windows(5).any(|s| s == b"Chest"));
        assert!(!world.change([0, 66, 5], boundary, AIR));
        let mut p = Packet::default();
        assert_eq!(world.pnx.as_ref().unwrap().encode((-1, 0), &mut p, None), 9);
        let mut r = Reader(&p.0);
        assert_eq!(r.take(16)?, [8, 0].repeat(8));
        assert_eq!(r.take(3)?, [8, 2, 5]);
        let words = r.take(1024)?;
        assert_eq!(words[(15 * 16 + 5) * 4], 16);
        assert_eq!(r.int()?, 4);
        assert_eq!(r.int()?, AIR);
        assert_eq!(r.int()?, stair);
        r.int()?;
        r.int()?;
        assert_eq!(r.byte()?, 3);
        let water = r.take(512)?;
        assert_eq!(water[(15 * 16 + 5) / 2 * 4 + 2], 4);
        assert_eq!(r.int()?, 2);
        r.int()?;
        r.int()?;
        assert_eq!(r.byte()?, 1);
        assert_eq!(r.int()?, 35);
        assert_eq!(r.take(23)?, [255; 23]);
        assert_eq!(r.byte()?, 0);
        r.end()?;
        assert_eq!(world.container(chest).loot().next().unwrap().count, 3);
        world.set_container(chest, Arc::default());
        assert!(world.change(pos, stair, AIR));
        world.save()?;
    }
    assert_eq!(files(&source)?, original);
    fs::rename(&source, root.0.join("offline"))?;
    let mut world = Terrain::default();
    world.attach_source(&root.0, "snapshot", false, Some(&source))?;
    assert_eq!(world.get(pos), AIR);
    assert!(world.container(chest).empty());
    assert!(world.change(pos, AIR, stair));
    world.save()?;
    drop(world);
    let p = root.0.join("snapshot").join(FILE);
    let mut bytes = fs::read(&p)?;
    bytes.push(0);
    fs::write(p, bytes)?;
    assert!(Terrain::default()
        .attach_world(&root.0, "snapshot", false)
        .is_err());
    Ok(())
}

#[test]
fn pnx_import_refuses_unmatched_properties_before_creating_world() -> Result<()> {
    let root = super::super::tests::Root::new()?;
    let source = root.0.join("source");
    fixture(&source, registry::first("oak_stairs").unwrap(), true)?;
    let err = Terrain::default()
        .attach_source(&root.0, "snapshot", false, Some(&source))
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("unsupported PNX state"),
        "{err:#}"
    );
    assert!(!root.0.join("snapshot").exists());
    Ok(())
}

#[test]
fn pnx_never_falls_back_to_rust_villages() -> Result<()> {
    let root = super::super::tests::Root::new()?;
    let missing = root.0.join("missing");
    let mut world = Terrain::default();
    assert!(world
        .attach_source(&root.0, "new", false, Some(&missing))
        .is_err());
    assert!(!root.0.join("new").exists());
    world.environment.get_mut().unwrap().seed = 1977;
    world.attach_world(&root.0, "v2", false)?;
    drop(world);
    let dir = root.0.join("v2");
    let original = files(&dir)?;
    assert!(Terrain::default()
        .attach_source(&root.0, "v2", false, Some(&missing))
        .is_err());
    assert_eq!(files(&dir)?, original);
    Ok(())
}
