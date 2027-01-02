//! LevelDB storage for flat subchunks and seeded normal world edits. Only open worlds this
//! implementation created. Reject unsupported data before accepting players.
use super::normal::jigsaw::Villages;
use super::{blocks, generated, write_words, Coords, Edits, Packet, Terrain};
use super::{Containers, Pos};
use crate::bedrock::inventory::{
    containers::{Container, Contents, Progress},
    SavedStack,
};
use crate::bedrock::wire::Reader;
use crate::config::Settings;

use anyhow::{ensure, Context, Result};
use flate2::{
    read::{DeflateDecoder, ZlibDecoder},
    write::DeflateEncoder,
    Compression,
};
use rusty_leveldb::{Compressor, CompressorList, LdbIterator, Options, WriteBatch, DB};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Component, Path},
    rc::Rc,
};

// Private record stored in the same WriteBatch as its chunk.
const DELTAS: &[u8] = b"AxolotlNormal1";
const CONTAINERS: &[u8] = b"AxolotlContainers1";
#[derive(serde::Serialize, serde::Deserialize)]
struct StoredBox<B> {
    pos: Pos,
    items: Vec<SavedStack<B>>,
    #[serde(default, skip_serializing_if = "Progress::idle")]
    progress: Progress,
}

const VERSION: u8 = 42;
const RAW_DEFLATE: u8 = 4;
mod level;
pub(super) mod pnx;
use level::Level;
struct RawDeflate;
impl Compressor for RawDeflate {
    fn encode(&self, block: Vec<u8>) -> rusty_leveldb::Result<Vec<u8>> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&block)?;
        Ok(encoder.finish()?)
    }
    fn decode(&self, block: Vec<u8>) -> rusty_leveldb::Result<Vec<u8>> {
        let mut data = Vec::new();
        DeflateDecoder::new(&block[..])
            .take(8_388_609)
            .read_to_end(&mut data)?;
        if data.len() > 8_388_608 {
            return Err(std::io::Error::other("oversized LevelDB block").into());
        }
        Ok(data)
    }
}

type States = HashMap<i32, Vec<u8>>;
fn states() -> Result<States> {
    let mut raw = Vec::new();
    ZlibDecoder::new(&include_bytes!("../../../protocol/2259/states.zlib")[..])
        .read_to_end(&mut raw)?;
    let mut r = Reader(&raw);
    let mut states = HashMap::new();
    while !r.0.is_empty() {
        let id = r.uint()? as i32;
        states.insert(id, r.bytes()?.to_owned());
    }
    Ok(states)
}
pub(super) struct Storage {
    normal: bool,
    db: DB,
    level: Level,
    states: States,
}
fn key((x, z): Coords, suffix: &[u8]) -> Vec<u8> {
    [
        x.to_le_bytes().as_slice(),
        z.to_le_bytes().as_slice(),
        suffix,
    ]
    .concat()
}
fn biome_data() -> Vec<u8> {
    let mut data = vec![0; 512];
    for _ in -4..20 {
        data.extend([0, 1, 0, 0, 0]);
    }
    data
}

fn options(new: bool) -> Options {
    let mut compressors = CompressorList::default();
    compressors.set_with_id(RAW_DEFLATE, RawDeflate);
    Options {
        block_size: 65536,
        compressor: RAW_DEFLATE,
        compressor_list: Rc::new(compressors),
        paranoid_checks: true,
        create_if_missing: new,
        // create_dir above reserves a new world exclusively. The library's
        // logger creates db/ before it checks error_if_exists.
        error_if_exists: false,
        ..Default::default()
    }
}
#[cfg(embedded_structures)]
const EMBEDDED: Option<&[u8]> = Some(include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/structures.nbt"
)));
#[cfg(not(embedded_structures))]
const EMBEDDED: Option<&[u8]> = None;

#[derive(Clone, Copy)]
struct Templates<'a> {
    local: &'a Path,
    embedded: Option<&'a [u8]>,
    required: bool,
}

impl<'a> Templates<'a> {
    // Only used during creation. After that, the world's pinned registry wins.
    fn load(self) -> Result<Option<(Villages, Cow<'a, [u8]>)>> {
        if self.local.try_exists()? {
            return Ok(Some(Villages::read(self.local)?));
        }
        if let Some(data) = self.embedded {
            let registry = Villages::parse(data).context("loading embedded structures.nbt")?;
            eprintln!("Using embedded structures.nbt");
            return Ok(Some((registry, Cow::Borrowed(data))));
        }
        ensure!(
            !self.required,
            "missing local structures.nbt and no embedded registry"
        );
        Ok(None)
    }
}

impl Storage {
    fn open(
        root: &Path,
        name: &str,
        flat: bool,
        source: Option<&Path>,
        templates: Option<Templates<'_>>,
        terrain: &mut Terrain,
    ) -> Result<Self> {
        ensure!(
            matches!(
                Path::new(name).components().collect::<Vec<_>>().as_slice(),
                [Component::Normal(_)]
            ) && !name.contains(['/', '\\']),
            "invalid level-name"
        );
        fs::create_dir_all(root)?;
        let directory = root.join(name);
        let env = terrain.environment.get_mut().unwrap();
        let db = directory.join("db");
        let states = states()?;
        let mut native = None;
        if let Some(templates) = templates {
            if !directory.try_exists()? {
                native = templates.load()?;
            }
        }
        let mut imported = None;
        if let Some(source) = source {
            if !directory.try_exists()? {
                let (snapshot, bytes) =
                    pnx::import(source, root, &states, env).context("PNX import failed")?;
                terrain.pnx = Some(snapshot);
                imported = Some(bytes);
            }
        }
        let new = match fs::create_dir(&directory) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e.into()),
        };
        let marker = if new {
            if let Some(bytes) = imported {
                pnx::save(&directory, &bytes)?;
                level::PNX
            } else if let Some((_, bytes)) = &native {
                crate::bedrock::atomic_write(&directory.join("structures.nbt"), bytes, false)?;
                level::NATIVE
            } else if flat {
                level::MARKER
            } else {
                level::NORMAL_V2
            }
        } else {
            let mut markers = [
                level::MARKER,
                level::NORMAL,
                level::NORMAL_V2,
                level::NATIVE,
                level::PNX,
            ]
            .into_iter()
            .filter(|name| directory.join(name).is_file());
            let found = markers.next();
            ensure!(
                !directory.is_symlink()
                    && !db.is_symlink()
                    && found.is_some()
                    && markers.next().is_none()
                    && db.join("CURRENT").is_file(),
                "refusing to modify existing or incomplete world {}",
                directory.display()
            );
            found.unwrap()
        };
        ensure!(
            source.is_none() || marker == level::PNX,
            "level-type=pnx needs a new level-name or a PNX snapshot"
        );
        ensure!(
            !templates.is_some_and(|t| t.required) || marker == level::NATIVE,
            "pnx-native needs a new level-name or an existing native village world"
        );
        if !new && marker == level::NATIVE {
            native = Some(Villages::read(&directory.join("structures.nbt"))?);
        }
        let digest = native
            .as_ref()
            .map(|(_, bytes)| openssl::sha::sha256(bytes));
        let normal = marker != level::MARKER;
        if normal && new && marker != level::PNX {
            let generator = if let Some((v, _)) = native.take() {
                super::normal::Generator::with_villages(env.seed, v)
            } else {
                super::normal::Generator::new(env.seed)
            };
            env.spawn = generator.spawn()?;
            terrain.normal = Some(generator);
        }
        if marker == level::PNX && !new {
            terrain.pnx = Some(pnx::Snapshot::reopen(&directory, &states, env)?);
        }
        let level = Level::prepare(
            &directory,
            name,
            new,
            marker,
            env,
            terrain.pnx.as_ref().map(|v| v.digest).or(digest),
        )?;
        if normal && !new && marker != level::PNX {
            terrain.normal = Some(if marker == level::NORMAL {
                super::normal::Generator::legacy(env.seed)
            } else if let Some((v, _)) = native.take() {
                super::normal::Generator::with_villages(env.seed, v)
            } else {
                super::normal::Generator::new(env.seed)
            });
        }
        if marker == level::PNX {
            let base = terrain.pnx.as_ref().context("missing PNX snapshot")?;
            ensure!(
                base.contains(super::coords(env.spawn)),
                "spawn outside PNX snapshot"
            );
        }
        let options = options(new);
        let mut storage = Self {
            normal,
            db: DB::open(db, options)?,
            level,
            states,
        };
        if new {
            if let Some(base) = &mut terrain.pnx {
                for (coord, items) in std::mem::take(&mut base.initial) {
                    storage.write(coord, &Edits::new(), items)?;
                }
                storage.db.flush()?;
            }
            storage.level.create()?;
        } else {
            storage.level.verify()?;
        }
        Ok(storage)
    }

    fn restore(
        &mut self,
        terrain: &Terrain,
        containers: &mut HashMap<Coords, Containers>,
    ) -> Result<HashMap<Coords, Edits>> {
        let mut pending = Vec::new();
        let mut chunks = HashMap::<Coords, Edits>::new();
        let mut iter = self.db.new_iter()?;
        while let Some((key, data)) = iter.next() {
            ensure!(key.len() >= 9, "short chunk key");
            let coords = (
                i32::from_le_bytes(key[..4].try_into()?),
                i32::from_le_bytes(key[4..8].try_into()?),
            );
            match &key[8..] {
                CONTAINERS => {
                    let records: Vec<StoredBox<serde_json::Value>> = serde_json::from_slice(&data)
                        .with_context(|| format!("invalid container record in chunk {coords:?}"))?;
                    pending.push((coords, records));
                }
                DELTAS if self.normal => {
                    let sections: std::collections::BTreeMap<i32, super::Section> =
                        serde_json::from_slice(&data)?;
                    for (sy, entries) in sections {
                        ensure!(
                            (-4..20).contains(&sy)
                                && !entries.is_empty()
                                && entries.windows(2).all(|w| w[0].0 < w[1].0)
                                && entries
                                    .iter()
                                    .all(|(idx, id)| *idx < 4096 && self.states.contains_key(id)),
                            "invalid normal world edits"
                        );
                        chunks
                            .entry(coords)
                            .or_default()
                            .insert(sy, std::sync::Arc::new(entries));
                    }
                }
                _ if self.normal => anyhow::bail!("unexpected normal world record"),
                [0x2c] => ensure!(data == [VERSION], "unsupported chunk version"),
                [0x2b] => ensure!(data == biome_data(), "unsupported biome palette"),
                [0x36] => ensure!(data == [2], "unpopulated chunk"),
                b"PMMPDataVersion" => {
                    ensure!(data == 1i64.to_le_bytes(), "unsupported world data version")
                }
                [0x2f, y] => {
                    let sy = *y as i8 as i32;
                    ensure!((-4..20).contains(&sy), "subchunk outside world");
                    let edits = decode(&data, sy, &self.states)?;
                    if !edits.is_empty() {
                        chunks
                            .entry(coords)
                            .or_default()
                            .insert(sy, std::sync::Arc::new(edits));
                    }
                }
                _ => anyhow::bail!("unsupported world record"),
            }
        }
        for (coord, records) in pending {
            for StoredBox {
                pos,
                items,
                progress,
            } in records
            {
                ensure!(
                    super::coords(pos) == coord && (-64..320).contains(&pos[1]),
                    "invalid stored container position"
                );
                if items.is_empty()
                    && progress.idle()
                    && terrain
                        .normal
                        .as_ref()
                        .is_some_and(|g| g.loot_table(pos).is_some())
                {
                    ensure!(
                        containers
                            .entry(coord)
                            .or_default()
                            .insert(pos, super::EMPTY.clone())
                            .is_none(),
                        "duplicate container"
                    );
                    continue;
                }
                let block = terrain.lookup(chunks.get(&coord), pos);
                let kind = Container::at(block).context("missing container block")?;
                ensure!(
                    kind != Container::Ender,
                    "ender items belong in player profiles"
                );
                let stacks = items
                    .into_iter()
                    .map(SavedStack::into_nbt)
                    .collect::<Result<Vec<_>>>()
                    .with_context(|| format!("invalid container item at {pos:?}"))?;
                let mut content = Contents::load(stacks, kind)
                    .with_context(|| format!("invalid container contents at {pos:?}"))?;
                ensure!(progress.valid(kind), "invalid machine timers");
                std::sync::Arc::make_mut(&mut content).1 = progress;
                ensure!(
                    containers
                        .entry(coord)
                        .or_default()
                        .insert(pos, content)
                        .is_none(),
                    "duplicate container"
                );
            }
        }
        Ok(chunks)
    }
    fn write(&mut self, coords: Coords, edits: &Edits, boxes: Containers) -> Result<()> {
        let mut batch = WriteBatch::default();
        if self.normal {
            let k = key(coords, DELTAS);
            if edits.is_empty() {
                batch.delete(&k);
            } else {
                let sections: std::collections::BTreeMap<_, _> =
                    edits.iter().map(|(sy, s)| (sy, s.as_ref())).collect();
                ensure!(
                    sections
                        .values()
                        .all(|s| s.iter().all(|(_, id)| self.states.contains_key(id))),
                    "unknown persistent state"
                );
                batch.put(&k, &serde_json::to_vec(&sections)?);
            }
        } else {
            batch.put(&key(coords, &[0x2c]), &[VERSION]);
            batch.put(&key(coords, b"PMMPDataVersion"), &1i64.to_le_bytes());
            batch.put(&key(coords, &[0x2b]), &biome_data());
            batch.put(&key(coords, &[0x36]), &[2]);
            for sy in -4..20 {
                let k = key(coords, &[0x2f, sy as u8]);
                if sy != 0 && !edits.contains_key(&sy) {
                    batch.delete(&k);
                    continue;
                }
                let mut p = Packet::default();
                let palette = write_words(&mut p, &blocks(edits, sy), false);
                for block in palette {
                    p.raw(
                        self.states
                            .get(&block)
                            .context("unknown persistent state")?,
                    );
                }
                batch.put(&k, &p.0);
            }
        }
        let k = key(coords, CONTAINERS);
        if boxes.is_empty() {
            batch.delete(&k);
        } else {
            let mut records = Vec::new();
            for (pos, contents) in boxes {
                records.push(StoredBox {
                    pos,
                    items: contents.save()?,
                    progress: contents.1,
                });
            }
            records.sort_by_key(|r| r.pos);
            batch.put(&k, &serde_json::to_vec(&records)?);
        }
        self.db.write(batch, false)?;
        Ok(())
    }
}

fn decode(data: &[u8], sy: i32, states: &States) -> Result<super::Section> {
    let mut r = Reader(data);
    ensure!(
        r.take(2)? == [8, 1],
        "unsupported subchunk version or layers"
    );
    let flags = r.byte()?;
    let bits = usize::from(flags >> 1);
    ensure!(
        flags & 1 == 0 && matches!(bits, 0..=6 | 8 | 16),
        "invalid disk palette"
    );
    let per_word = 32usize.checked_div(bits).unwrap_or(4096);
    let (words, size) = if bits == 0 {
        (&[][..], 1)
    } else {
        let words = r.take(4096usize.div_ceil(per_word) * 4)?;
        (words, u32::from_le_bytes(r.take(4)?.try_into()?) as usize)
    };
    ensure!(
        size > 0 && size <= 4096 && size <= 1 << bits,
        "invalid palette size"
    );
    let mut palette = Vec::with_capacity(size);
    // Only exact little-endian compounds generated from our pinned registry
    // are accepted. Never guess at a palette entry from another schema.
    for _ in 0..size {
        let (&id, tag) = states
            .iter()
            .find(|(_, tag)| r.0.starts_with(tag))
            .context("unsupported block state")?;
        r.take(tag.len())?;
        palette.push(id);
    }
    r.end()?;
    let mut edits = Vec::new();
    for i in 0usize..4096 {
        let index = if bits == 0 {
            0
        } else {
            let start = i / per_word * 4;
            let word = u32::from_le_bytes(words[start..start + 4].try_into()?);
            (word as usize >> ((i % per_word) * bits)) & ((1 << bits) - 1)
        };
        let id = *palette.get(index).context("bad block index")?;
        if id != generated(sy * 16 + (i & 15) as i32) {
            edits.push((i as u16, id));
        }
    }
    edits.shrink_to_fit();
    Ok(edits)
}
impl Terrain {
    #[cfg(test)]
    pub fn attach(&mut self, root: &Path, name: &str) -> Result<()> {
        self.attach_world(root, name, true)
    }
    #[cfg(test)]
    pub fn attach_world(&mut self, root: &Path, name: &str, flat: bool) -> Result<()> {
        self.attach_source(root, name, flat, None)
    }
    #[cfg(test)]
    pub fn attach_source(
        &mut self,
        root: &Path,
        name: &str,
        flat: bool,
        source: Option<&Path>,
    ) -> Result<()> {
        self.attach_templates(root, name, flat, source, None)
    }
    pub(in crate::bedrock) fn attach_configured(
        &mut self,
        root: &Path,
        settings: &Settings,
    ) -> Result<()> {
        let source = settings.pnx_source.as_deref();
        let templates = (!settings.flat && source.is_none()).then_some(Templates {
            local: Path::new("structures.nbt"),
            embedded: EMBEDDED,
            required: settings.native,
        });
        self.attach_templates(root, &settings.world, settings.flat, source, templates)
    }
    fn attach_templates(
        &mut self,
        root: &Path,
        name: &str,
        flat: bool,
        source: Option<&Path>,
        templates: Option<Templates<'_>>,
    ) -> Result<()> {
        let mut storage = Storage::open(root, name, flat, source, templates, self)?;
        let mut containers = HashMap::new();
        *self.chunks.get_mut().unwrap() = storage.restore(self, &mut containers)?;
        *self.containers.get_mut().unwrap() = containers;
        let ticks = self.ticking.get_mut().unwrap();
        for (&(cx, cz), sections) in self.chunks.get_mut().unwrap().iter() {
            for (&sy, entries) in sections {
                for &(key, id) in entries.iter() {
                    let k = i32::from(key);
                    ticks.track(
                        [
                            cx * 16 + (k >> 8),
                            sy * 16 + (k & 15),
                            cz * 16 + ((k >> 4) & 15),
                        ],
                        id,
                    );
                }
            }
        }
        *self.storage.get_mut().unwrap() = Some(storage);
        Ok(())
    }
    pub fn save(&self) -> Result<usize> {
        let mut storage = self.storage.lock().unwrap();
        let Some(storage) = storage.as_mut() else {
            return Ok(0);
        };
        // Capture both halves of a cross-chunk transaction at one point
        // in time. Release all world locks before touching LevelDB.
        let (dirty, snapshots) = {
            let chunks = self.chunks.lock().unwrap();
            let boxes = self.containers.lock().unwrap();
            let dirty = std::mem::take(&mut *self.dirty.lock().unwrap());
            let snapshots = dirty
                .iter()
                .map(|coords| {
                    (
                        *coords,
                        chunks.get(coords).cloned().unwrap_or_default(),
                        boxes.get(coords).cloned().unwrap_or_default(),
                    )
                })
                .collect::<Vec<_>>();
            (dirty, snapshots)
        };
        let result = (|| -> Result<()> {
            for (coords, snapshot, boxes) in snapshots {
                storage.write(coords, &snapshot, boxes)?;
            }
            if !dirty.is_empty() {
                storage.db.flush()?
            }
            let env = *self.environment.lock().unwrap();
            storage.level.save(env)
        })();
        if let Err(e) = result {
            self.dirty.lock().unwrap().extend(dirty);
            return Err(e);
        }
        Ok(dirty.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::world::{AIR, DIRT, GRASS_BLOCK};
    use std::path::PathBuf;

    pub(super) struct Root(pub(super) PathBuf);
    impl Root {
        pub(super) fn new() -> Result<Self> {
            let id = getrandom::u64().map_err(|e| anyhow::anyhow!(e.to_string()))?;
            let path = std::env::temp_dir().join(format!("axolotl-world-{id}"));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn jigsaw_embedded_works_without_an_external_registry() -> Result<()> {
        use super::super::normal::jigsaw::tests::fixture;
        let root = Root::new()?;
        let local = root.0.join("structures.nbt");
        let data = fixture(1460042000);
        let templates = Templates {
            local: &local,
            embedded: Some(&data),
            required: false,
        };
        let open = |name: &str, assets: Templates<'_>| -> Result<()> {
            let mut terrain = Terrain::default();
            terrain.environment.get_mut().unwrap().seed = 1977;
            terrain.attach_templates(&root.0, name, false, None, Some(assets))
        };
        let broken = Templates {
            embedded: Some(b"invalid"),
            ..templates
        };
        assert!(open("invalid", broken).is_err());
        assert!(!root.0.join("invalid").exists());
        open("new", templates)?;
        let dir = root.0.join("new");
        assert!(dir.join(level::NATIVE).is_file());
        assert_eq!(fs::read(dir.join("structures.nbt"))?, data);
        assert!(!local.exists());
        // Reopening still uses the pinned copy even after the binary changes.
        open("new", broken)?;
        let other = fixture(1549804739);
        fs::write(&local, &other)?;
        open("override", templates)?;
        assert_eq!(fs::read(root.0.join("override/structures.nbt"))?, other);
        open("new", templates)?;
        assert_eq!(fs::read(dir.join("structures.nbt"))?, data);
        Ok(())
    }
    #[test]
    fn jigsaw_world_pins_templates_and_checks_digest() -> Result<()> {
        use super::super::normal::jigsaw::tests::fixture;
        let root = Root::new()?;
        let src = root.0.join("templates.nbt");
        let dir = root.0.join("native");
        let open = || {
            let mut world = Terrain::default();
            world.environment.get_mut().unwrap().seed = 1977;
            let templates = Templates {
                local: &src,
                embedded: None,
                required: true,
            };
            world.attach_templates(&root.0, "native", false, None, Some(templates))?;
            Ok::<_, anyhow::Error>(world)
        };
        assert!(open().is_err() && !dir.exists());
        fs::write(&src, fixture(1460042000))?;
        let world = open()?;
        assert!(dir.join(level::NATIVE).is_file());
        let pos = [72, 68, 24];
        let initial = world.get(pos);
        let edited = if initial == AIR { DIRT } else { AIR };
        assert!(world.change(pos, initial, edited));
        world.save()?;
        drop(world);
        fs::remove_file(&src)?;
        assert_eq!(open()?.get(pos), edited);
        fs::write(dir.join("structures.nbt"), fixture(1549804739))?;
        assert!(open().is_err());
        Ok(())
    }
    #[test]
    fn normal_v1_keeps_legacy_blocks_and_rejects_marker_swaps() -> Result<()> {
        let root = Root::new()?;
        let dir = root.0.join("legacy");
        fs::create_dir(&dir)?;
        let mut env = super::super::Environment::new(0, 2);
        env.seed = 1977;
        let generator = super::super::normal::Generator::legacy(env.seed);
        env.spawn = generator.spawn()?;
        Level::prepare(&dir, "legacy", true, level::NORMAL, &mut env, None)?.create()?;
        drop(DB::open(dir.join("db"), Options::default())?);
        let pos = [72, 68, 24];
        let original = generator.get(pos);
        let changed = if original == AIR { DIRT } else { AIR };
        {
            let mut terrain = Terrain::default();
            terrain.attach_world(&root.0, "legacy", false)?;
            assert_eq!(terrain.get(pos), original);
            assert!(terrain.change(pos, original, changed));
            terrain.save()?;
        }
        {
            let mut terrain = Terrain::default();
            terrain.attach_world(&root.0, "legacy", true)?;
            assert_eq!(terrain.get(pos), changed);
            assert_eq!(terrain.environment.lock().unwrap().spawn, env.spawn);
        }
        fs::rename(dir.join(level::NORMAL), dir.join(level::NORMAL_V2))?;
        assert!(Terrain::default()
            .attach_world(&root.0, "legacy", false)
            .is_err());
        Ok(())
    }

    #[test]
    fn village_loot_survives_restart_and_cannot_be_farmed() -> Result<()> {
        let root = Root::new()?;
        let pos = [63, 69, 4];
        let chest;
        {
            let mut t = Terrain::default();
            t.environment.get_mut().unwrap().seed = 1977;
            t.attach_world(&root.0, "loot", false)?;
            chest = t.get(pos);
            assert_eq!(Container::at(chest), Some(Container::Chest));
            assert_eq!(t.get([63, 70, 4]), AIR);
            let c = t.container(pos);
            assert!(!c.empty());
            assert!(std::sync::Arc::ptr_eq(&c, &t.container(pos)));
            assert!(!t.change(pos, chest, AIR));
            t.save()?;
        }
        {
            let mut t = Terrain::default();
            t.attach_world(&root.0, "loot", false)?;
            assert!(!t.container(pos).empty());
            t.set_container(pos, super::super::EMPTY.clone());
            assert!(t.change(pos, chest, AIR));
            t.save()?;
        }
        let mut t = Terrain::default();
        t.attach_world(&root.0, "loot", false)?;
        assert_eq!(t.get(pos), AIR);
        assert!(t.change(pos, AIR, chest));
        assert!(t.container(pos).empty());
        Ok(())
    }

    #[test]
    fn normal_spawn_edits_and_seed_survive_generator_setting_changes() -> Result<()> {
        let root = Root::new()?;
        let seed = -879462;
        let spawn;
        let original;
        let modified;
        let pos = [-17, -64, 3];
        let tower = [-18, 319, 3];
        {
            let mut t = Terrain::default();
            t.environment.get_mut().unwrap().seed = seed;
            t.attach_world(&root.0, "normal", false)?;
            spawn = t.environment.lock().unwrap().spawn;
            let [x, y, z] = spawn;
            assert!(y >= 64);
            assert_ne!(t.get([x, y - 1, z]), AIR);
            assert_eq!(t.get(spawn), AIR);
            assert_eq!(t.get([x, y + 1, z]), AIR);
            original = t.chunk(-2, 0).0;
            assert!(t.change(pos, super::super::BEDROCK, AIR));
            assert!(t.change(tower, AIR, DIRT));
            modified = t.chunk(-2, 0).0;
            assert_ne!(original, modified);
            assert_eq!(t.save()?, 1);
        }
        {
            let mut t = Terrain::default();
            t.attach_world(&root.0, "normal", true)?;
            let env = *t.environment.lock().unwrap();
            assert_eq!((env.seed, env.spawn), (seed, spawn));
            assert_eq!(t.get(pos), AIR);
            assert_eq!(t.get(tower), DIRT);
            assert_eq!(t.chunk(-2, 0).0, modified);
            assert!(t.change(pos, AIR, super::super::BEDROCK));
            assert!(t.change(tower, DIRT, AIR));
            assert_eq!(t.counts().changes, 0);
            assert_eq!(t.save()?, 1);
        }
        let mut t = Terrain::default();
        t.attach_world(&root.0, "normal", false)?;
        assert_eq!(t.chunk(-2, 0).0, original);
        Ok(())
    }

    #[test]
    fn save_reload_and_restore_flat_chunks() -> Result<()> {
        let root = Root::new()?;
        let path = &root.0;
        let initial;
        let modified;
        {
            let mut terrain = Terrain::default();
            terrain.attach(path, "world")?;
            initial = terrain.chunk(-1, 1).0;
            assert!(terrain.change([-1, 3, 17], GRASS_BLOCK, AIR));
            assert!(terrain.change([-3, -20, 17], AIR, DIRT));
            assert!(terrain.change([3, 319, -1], AIR, GRASS_BLOCK));
            modified = terrain.chunk(-1, 1).0;
            assert_eq!(terrain.save()?, 2);
            assert_eq!(terrain.save()?, 0);
            let mut lock = terrain.storage.lock().unwrap();
            let db = &mut lock.as_mut().unwrap().db;
            assert_eq!(&db.get(&key((-1, 1), &[0x2c])).unwrap()[..], &[42]);
            assert_eq!(&db.get(&key((-1, 1), &[0x2f, 0])).unwrap()[..3], &[8, 1, 4]);
            db.compact_range(&[0], &[255; 32])?;
        }
        {
            let mut terrain = Terrain::default();
            terrain.attach_world(path, "world", false)?;
            assert_eq!(terrain.chunk(-1, 1).0, modified);
            assert_eq!(terrain.get([3, 319, -1]), GRASS_BLOCK);
            assert!(terrain.change([-1, 3, 17], AIR, GRASS_BLOCK));
            assert!(terrain.change([-3, -20, 17], DIRT, AIR));
            assert_eq!(terrain.save()?, 1);
        }
        let mut terrain = Terrain::default();
        terrain.attach(path, "world")?;
        assert_eq!(terrain.chunk(-1, 1).0, initial);
        assert_eq!(terrain.get([3, 319, -1]), GRASS_BLOCK);
        Ok(())
    }
    #[test]
    fn interactive_states_and_schedules_survive_restart() -> Result<()> {
        use crate::bedrock::states::{first, orient, set};
        let root = Root::new()?;
        let cases = [
            (
                [-3, 4, 21],
                set(first("wheat").unwrap(), "growth", 6).unwrap(),
            ),
            (
                [2, 5, 9],
                set(first("composter").unwrap(), "composter_fill_level", 8).unwrap(),
            ),
            ([3, 4, 9], orient(first("oak_log").unwrap(), 4, 0., 0.)),
            (
                [4, 4, 9],
                set(first("cauldron").unwrap(), "fill_level", 4).unwrap(),
            ),
            (
                [-17, 18, -30],
                set(first("stone_button").unwrap(), "button_pressed_bit", 1).unwrap(),
            ),
        ];
        {
            let mut terrain = Terrain::default();
            terrain.attach(&root.0, "test")?;
            for (pos, id) in cases {
                assert!(terrain.change(pos, AIR, id));
            }
            terrain.save()?;
        }
        let mut terrain = Terrain::default();
        terrain.attach(&root.0, "test")?;
        for (pos, id) in cases {
            assert_eq!(terrain.get(pos), id);
        }
        assert!(terrain.ticking.lock().unwrap().scheduled(cases[0].0));
        assert!(terrain.ticking.lock().unwrap().scheduled(cases[4].0));
        Ok(())
    }
    #[test]
    fn existing_world_is_not_modified() -> Result<()> {
        let root = Root::new()?;
        let dir = root.0.join("world");
        fs::create_dir(&dir)?;
        fs::write(dir.join("level.dat"), b"existing level")?;
        assert!(Terrain::default().attach(&root.0, "world").is_err());
        assert!(!dir.join("db").exists());
        assert_eq!(fs::read(dir.join("level.dat"))?, b"existing level");
        for invalid in ["", "..", "../another", "a/b", "a\\b"] {
            assert!(Terrain::default().attach(&root.0, invalid).is_err());
        }
        Ok(())
    }
    #[test]
    fn invalid_block_palette_is_rejected() -> Result<()> {
        let states = states()?;
        for raw in [
            &[8, 1, 0][..],
            &[8, 1, 1, 10, 0, 0, 0],
            &[8, 2, 0],
            &[8, 1, 32, 0],
        ] {
            assert!(decode(raw, 0, &states).is_err());
        }
        Ok(())
    }
}
