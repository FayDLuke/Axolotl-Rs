//! PowerNukkitX StructureRegistry / PNXStructure.fromNbt, read locally.
//! Only the village subtree is needed. The server does not fetch templates.
use super::*;
use anyhow::{ensure, Context, Result};
use fastnbt::{ByteArray, IntArray, Value};
use flate2::read::{GzDecoder, ZlibDecoder};
use serde::Deserialize;
use std::{borrow::Cow, io::Read, path::Path};

type Row = (i32, u16, u16, i8, u8);
type Pools = HashMap<String, HashMap<String, Vec<String>>>;
pub(super) type Rotated = [u16; 4];
pub(super) const VOID: u16 = u16::MAX;
pub(super) struct PaletteEntry {
    pub blocks: Rotated,
    pub face: i8,
    pub turn: u8,
}

pub(super) struct Rules {
    pub states: HashMap<i32, PaletteEntry>,
    pub pools: Pools,
}
impl Rules {
    pub fn load() -> Self {
        let (rows, pools): (Vec<Row>, Pools) = serde_json::from_reader(ZlibDecoder::new(
            &include_bytes!("../../../../../protocol/2259/pnx_jigsaw.zlib")[..],
        ))
        .expect("embedded PNX tables");
        let mut next = vec![0; rows.len()];
        for &(_, id, to, _, _) in &rows {
            next[id as usize] = to;
        }
        let states = rows
            .into_iter()
            .map(|(hash, id, first, face, turn)| {
                let second = next[first as usize];
                let blocks = match face {
                    -2 => [VOID; 4],
                    -1 => [id, first, second, next[second as usize]],
                    _ => [AIR as u16; 4],
                };
                (hash, PaletteEntry { blocks, face, turn })
            })
            .collect();
        Self { states, pools }
    }
}
#[derive(Deserialize)]
struct Root {
    village: Value,
}
#[derive(Deserialize)]
pub(super) struct Raw {
    size: IntArray,
    palette: Vec<i32>,
    blocks: ByteArray,
    #[serde(default)]
    jigsaw: Vec<Joint>,
}
#[derive(Deserialize)]
struct Joint {
    pos: IntArray,
    final_state: i32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    pool: String,
    #[serde(default)]
    joint: String,
    #[serde(default)]
    selection_priority: i32,
    #[serde(default)]
    placement_priority: i32,
}
pub(super) fn normalize(key: &str) -> &str {
    key.split_once(':').map_or(key, |(_, v)| v)
}
fn triple(v: IntArray) -> Result<Pos> {
    v.into_inner()
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected XYZ triple"))
}
impl Raw {
    fn resolve(self, path: &str, rules: &Rules) -> Result<Template> {
        let size = triple(self.size)?;
        ensure!(
            size.iter().all(|s| (1..=64).contains(s)),
            "invalid village dimensions {size:?}"
        );
        let blocks = self
            .blocks
            .into_inner()
            .into_iter()
            .map(|n| n as u8)
            .collect::<Vec<_>>();
        ensure!(
            size.iter().product::<i32>() as usize == blocks.len(),
            "invalid block count"
        );
        ensure!(
            self.palette.len() <= 255
                && blocks.iter().all(|&v| usize::from(v) <= self.palette.len()),
            "invalid palette index"
        );
        let lookup = |key: &i32| {
            rules
                .states
                .get(key)
                .with_context(|| format!("unknown protocol 2259 state hash {key}"))
        };
        let palette = self
            .palette
            .iter()
            .map(lookup)
            .collect::<Result<Vec<_>>>()?;
        let mut sockets = Vec::new();
        ensure!(self.jigsaw.len() <= 256, "too many jigsaws");
        let mut seen = HashSet::new();
        for j in self.jigsaw {
            let pos = triple(j.pos)?;
            ensure!(
                pos.iter().zip(size).all(|(&n, s)| (0..s).contains(&n)) && seen.insert(pos),
                "invalid jigsaw coordinate"
            );
            let [x, y, z] = pos;
            let index = (x + size[0] * (y + size[1] * z)) as usize;
            let slot = blocks[index];
            ensure!(slot > 0, "jigsaw points to structure void");
            let state = palette[usize::from(slot) - 1];
            ensure!(
                (0..=5).contains(&state.face),
                "jigsaw marker points to a non-jigsaw block"
            );
            let face = state.face as usize;
            let top = if face >= 2 {
                1
            } else {
                rotate_face(
                    2,
                    if face == 0 {
                        state.turn
                    } else {
                        (4 - state.turn) % 4
                    },
                )
            };
            sockets.push(Socket {
                pos,
                face,
                top,
                name: normalize(&j.name).to_owned(),
                target: normalize(&j.target).to_owned(),
                pool: normalize(&j.pool).to_owned(),
                rollable: j.joint == "rollable" || (j.joint.is_empty() && face < 2),
                selection: j.selection_priority,
                placement: j.placement_priority,
                final_state: lookup(&j.final_state)?.blocks,
            });
        }
        let mut ids = vec![[VOID; 4]];
        ids.extend(palette.iter().map(|v| v.blocks));
        Ok(Template {
            size,
            blocks,
            ids,
            sockets,
            road: path.contains("/streets/") || path.contains("/terminators/"),
            decor: path.contains("lamp") || path.contains("_decoration_"),
            raised: path.contains("desert_lamp") || path.contains("taiga_lamp_post"),
            loot: loot(path),
        })
    }
}
fn collect(
    path: &str,
    value: Value,
    rules: &Rules,
    out: &mut HashMap<String, Arc<Template>>,
) -> Result<()> {
    ensure!(
        path.len() <= 512 && path.matches('/').count() <= 12,
        "invalid PNX path"
    );
    let Value::Compound(fields) = value else {
        anyhow::bail!("expected PNX subtree at {path}")
    };
    for (key, v) in fields {
        if key == "object" {
            let raw: Raw =
                fastnbt::from_value(&v).with_context(|| format!("invalid PNX object {path}"))?;
            let piece = raw
                .resolve(path, rules)
                .with_context(|| format!("PNX template {path}"))?;
            ensure!(
                out.insert(path.to_owned(), Arc::new(piece)).is_none(),
                "duplicate PNX template"
            );
        } else if matches!(&v, Value::Compound(_)) {
            collect(&format!("{path}/{key}"), v, rules, out)?;
        }
    }
    Ok(())
}

impl Villages {
    pub(in crate::bedrock::terrain) fn read(path: &Path) -> Result<(Self, Cow<'static, [u8]>)> {
        let meta = std::fs::symlink_metadata(path)
            .with_context(|| format!("missing local {}", path.display()))?;
        ensure!(
            meta.is_file() && meta.len() <= 32 << 20,
            "invalid structures.nbt file"
        );
        let data = std::fs::read(path)?;
        let r = Self::parse(&data).with_context(|| format!("loading {}", path.display()))?;
        Ok((r, Cow::Owned(data)))
    }
    pub(in crate::bedrock::terrain) fn parse(data: &[u8]) -> Result<Self> {
        const LIMIT: u64 = 128 << 20;
        let mut bytes = Vec::new();
        GzDecoder::new(data)
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= LIMIT,
            "oversize PNX template registry"
        );
        let root: Root =
            fastnbt::from_bytes_with_opts(&bytes, fastnbt::DeOpts::default().max_seq_len(1 << 20))?;
        let rules = Rules::load();
        let mut pieces = HashMap::new();
        collect("village", root.village, &rules, &mut pieces)?;
        let mut available = 0;
        for (style, pools) in &rules.pools {
            let pool = &pools[&format!("village/{style}/town_centers")];
            if pool.iter().any(|name| pieces.contains_key(normalize(name))) {
                available += 1;
            }
        }
        ensure!(
            available > 0,
            "no recognized village town center in structures.nbt"
        );
        let width = pieces
            .values()
            .map(|p| p.size[0].max(p.size[2]))
            .max()
            .unwrap();
        eprintln!(
            "Native Rust jigsaw loaded {} village templates, {available}/5 styles",
            pieces.len()
        );
        Ok(Self {
            pieces,
            pools: rules.pools,
            range: (width * 8 + 15) / 16,
            plans: Mutex::default(),
        })
    }
}
