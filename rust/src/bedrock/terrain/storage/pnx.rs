//! Import the *result* of the original PNX generator. The Rust server has
//! no template fallback. PNXStructureParser data and jigsaw logic stay in PNX.
use super::super::{coords, Environment, AIR};
use super::*;
use flate2::write::ZlibEncoder;
use openssl::sha::sha256;
use std::path::PathBuf;

mod nbt;
mod palette;
use palette::Column;

// Together the two built-in palettes cover every runtime ID, including
// orientations and growth stages that have no creative inventory entry.
pub(in crate::bedrock) fn visit_states(mut visit: impl FnMut(i32, &str, bool)) -> Result<()> {
    for bytes in [
        &include_bytes!("../../../../protocol/2259/states.zlib")[..],
        &include_bytes!("../../../../protocol/2259/pnx_states.zlib")[..],
    ] {
        let mut raw = Vec::new();
        ZlibDecoder::new(bytes).read_to_end(&mut raw)?;
        let mut r = Reader(&raw);
        while !r.0.is_empty() {
            let id = r.uint()? as i32;
            let state = nbt::state(&mut Reader(r.bytes()?))?;
            visit(
                id,
                state.name().trim_start_matches("minecraft:"),
                state.open(),
            );
        }
    }
    Ok(())
}

const MAX: usize = 256 * 1024 * 1024;
const FILE: &str = "pnx-overworld.zlib";

pub(in crate::bedrock::terrain) struct Snapshot {
    columns: HashMap<Coords, Column>,
    barrier: i32,
    pub(super) digest: [u8; 32],
    pub(super) initial: HashMap<Coords, Containers>,
}

impl Snapshot {
    pub(in crate::bedrock::terrain) fn chests(&self, key: Coords) -> &[Pos] {
        self.columns.get(&key).map_or(&[], |c| c.chests.as_slice())
    }
    pub(in crate::bedrock::terrain) fn contains(&self, key: Coords) -> bool {
        self.columns.contains_key(&key)
    }
    pub(in crate::bedrock::terrain) fn biome_at(&self, pos: Pos) -> i32 {
        self.columns
            .get(&coords(pos))
            .map_or(1, |c| c.biome_at(pos))
    }

    pub(in crate::bedrock::terrain) fn get(&self, pos: Pos) -> i32 {
        if !(-64..320).contains(&pos[1]) {
            return AIR;
        }
        self.columns
            .get(&coords(pos))
            .map_or(self.barrier, |c| c.get(pos))
    }
    pub(in crate::bedrock::terrain) fn encode(
        &self,
        key: Coords,
        p: &mut Packet,
        edits: Option<&Edits>,
    ) -> u32 {
        if let Some(column) = self.columns.get(&key) {
            return column.encode(p, edits);
        }
        // Unpopulated coordinates form a closed boundary. Never synthesize
        // terrain that might be mistaken for part of the imported world.
        for _ in 0..24 {
            p.raw(&[8, 1, 1]);
            p.int(self.barrier);
        }
        p.raw(&[1]);
        p.int(1);
        p.raw(&[255; 23]);
        p.raw(&[0]);
        24
    }

    pub(super) fn read(
        data: &[u8],
        states: &States,
        env: &mut Environment,
        new: bool,
    ) -> Result<Self> {
        let mut bytes = Vec::new();
        ZlibDecoder::new(data)
            .take((MAX + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX,
            "PNX snapshot exceeds 256 MiB uncompressed"
        );
        let mut r = Reader(&bytes);
        ensure!(r.take(4)? == b"PNX1", "bad PNX snapshot");
        let (seed, spawn) = nbt::header(r.bytes()?)?;
        if new {
            env.seed = seed;
            env.spawn = spawn;
        }
        let mut catalog = HashMap::new();
        let mut extra = Vec::new();
        ZlibDecoder::new(&include_bytes!("../../../../protocol/2259/pnx_states.zlib")[..])
            .read_to_end(&mut extra)?;
        let mut extra = Reader(&extra);
        let mut barrier = None;
        while !extra.0.is_empty() {
            let id = extra.uint()? as i32;
            let state = nbt::state(&mut Reader(extra.bytes()?))?;
            if state.name() == "minecraft:barrier" {
                barrier = Some(id);
            }
            ensure!(
                catalog.insert(state, id).is_none(),
                "ambiguous extended registry entry"
            );
        }
        for (&id, nbt) in states {
            let state = nbt::state(&mut Reader(nbt))?;
            if state.name() == "minecraft:barrier" {
                barrier = Some(id);
            }
            ensure!(
                catalog.insert(state, id).is_none(),
                "ambiguous registry entry"
            );
        }
        let mut columns = HashMap::<Coords, Column>::new();
        let mut entities = Vec::new();
        while !r.0.is_empty() {
            let key = r.bytes()?;
            let value = r.bytes()?;
            ensure!(matches!(key.len(), 9 | 10), "bad PNX snapshot key");
            let coord = (
                i32::from_le_bytes(key[..4].try_into()?),
                i32::from_le_bytes(key[4..8].try_into()?),
            );
            ensure!(
                coord.0.unsigned_abs() <= 1875000 && coord.1.unsigned_abs() <= 1875000,
                "PNX chunk outside world"
            );
            if key[8..] == [0x31] {
                if new {
                    entities.push((coord, value));
                }
                continue;
            }
            columns
                .entry(coord)
                .or_default()
                .load(&key[8..], value, &catalog)
                .with_context(|| format!("PNX chunk {coord:?}"))?;
        }
        ensure!(
            columns.values().all(Column::complete),
            "missing biome data for a PNX chunk"
        );
        ensure!(
            columns.contains_key(&coords(spawn)),
            "PNX spawn {spawn:?} is outside populated chunks"
        );
        for (&coord, column) in &mut columns {
            column.index_chests(coord);
        }
        let mut world = Self {
            barrier: barrier.context("missing boundary block")?,
            columns,
            digest: sha256(data),
            initial: HashMap::new(),
        };
        let mut unsupported = 0;
        for (coord, value) in entities {
            unsupported += nbt::containers(&mut world, coord, value)?;
        }
        eprintln!(
            "PNX Overworld loaded {} populated chunks, seed {seed}, original spawn {spawn:?}",
            world.columns.len()
        );
        if unsupported > 0 {
            eprintln!("PNX preserved {unsupported} unsupported block entities or item stacks in {FILE} only");
        }
        Ok(world)
    }

    pub(super) fn reopen(dir: &Path, states: &States, env: &mut Environment) -> Result<Self> {
        let path = dir.join(FILE);
        check_file(&path, MAX as u64)?;
        Self::read(&fs::read(path)?, states, env, false)
    }
}

fn check_file(path: &Path, max: u64) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("missing {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() <= max,
        "invalid file {}",
        path.display()
    );
    Ok(())
}

// rusty-leveldb recovers journals and creates logs even for a read session.
// Only let it touch a private, disposable copy of a stopped server's database.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub(super) fn import(
    source: &Path,
    root: &Path,
    states: &States,
    env: &mut Environment,
) -> Result<(Snapshot, Vec<u8>)> {
    let level = source.join("level.dat");
    check_file(&level, 16 * 1024 * 1024)?;
    let metadata = fs::read(&level)?;
    let db = source.join("db");
    ensure!(fs::symlink_metadata(&db)?.is_dir(), "invalid PNX database");
    check_file(&db.join("CURRENT"), 4096)?;
    let id = getrandom::u64().map_err(|e| anyhow::anyhow!("{e}"))?;
    let path = root.join(format!(".pnx-import-{id:016x}"));
    fs::create_dir(&path)?;
    let scratch = Scratch(path);
    let mut originals = Vec::new();
    for entry in fs::read_dir(db)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(file) = name.to_str() else { continue };
        if !(file == "CURRENT"
            || file.starts_with("MANIFEST-")
            || file.ends_with(".ldb")
            || file.ends_with(".sst")
            || file.ends_with(".log"))
        {
            continue;
        }
        ensure!(entry.file_type()?.is_file(), "invalid PNX database entry");
        let m = entry.metadata()?;
        originals.push((entry.path(), m.len(), m.modified()?));
        fs::copy(entry.path(), scratch.0.join(name))?;
    }
    for (file, len, time) in originals {
        let m = fs::metadata(file)?;
        ensure!(
            m.len() == len && m.modified()? == time,
            "PNX database changed during import, stop PNX first"
        );
    }
    let current = fs::read_to_string(scratch.0.join("CURRENT"))?;
    let manifest = current.trim_end();
    ensure!(
        manifest
            .strip_prefix("MANIFEST-")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
            && scratch.0.join(manifest).is_file(),
        "invalid PNX manifest"
    );
    ensure!(
        fs::read(&level)? == metadata,
        "PNX level.dat changed during import"
    );
    let mut db = DB::open(&scratch.0, options(false))?;
    let mut iter = db.new_iter()?;
    let mut finished = std::collections::HashSet::new();
    while let Some((k, v)) = iter.next() {
        if k.len() == 9 && k[8] == 0x36 && v[..] == 2i32.to_le_bytes() {
            finished.insert(<[u8; 8]>::try_from(&k[..8])?);
        }
    }
    ensure!(!finished.is_empty(), "no finalized PNX Overworld chunks");
    let mut out = Packet::default();
    out.raw(b"PNX1");
    out.bytes(&metadata);
    let mut iter = db.new_iter()?;
    while let Some((k, v)) = iter.next() {
        if k.len() < 9
            || !matches!(&k[8..], [0x2b] | [0x2f, _] | [0x31])
            || !finished.contains(&k[..8])
        {
            continue;
        }
        ensure!(
            out.0.len() + k.len() + v.len() + 10 <= MAX,
            "PNX terrain exceeds 256 MiB uncompressed"
        );
        out.bytes(&k);
        out.bytes(&v);
    }
    let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
    z.write_all(&out.0)?;
    let encoded = z.finish()?;
    drop(out);
    ensure!(encoded.len() <= MAX, "PNX snapshot too large");
    let snapshot = Snapshot::read(&encoded, states, env, true)?;
    ensure!(
        finished.len() == snapshot.columns.len(),
        "incomplete PNX world"
    );
    Ok((snapshot, encoded))
}

pub(super) fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::bedrock::atomic_write(&path.join(FILE), bytes, false)
}

#[cfg(test)]
mod tests;
