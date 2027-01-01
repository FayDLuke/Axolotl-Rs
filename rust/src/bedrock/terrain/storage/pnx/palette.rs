//! PNX stores XZY indices in little-endian words. Preserve the two block
//! layers and all 24 biome palettes. Only edited sections need repacking.
use super::super::super::{write_palette, AIR};
use super::*;
type Catalog<'a> = HashMap<nbt::State<'a>, i32>;

pub(super) struct Palette {
    bits: usize,
    words: Vec<u32>,
    ids: Vec<i32>,
}
impl Palette {
    fn parse(r: &mut Reader<'_>, header: u8, states: Option<&Catalog<'_>>) -> Result<Self> {
        let bits = usize::from(header >> 1);
        ensure!(
            matches!(bits, 0..=6 | 8 | 16) && (header & 1 == 0) == states.is_some(),
            "invalid PNX palette header {header}"
        );
        let per_word = 32usize.checked_div(bits);
        let n = per_word.map_or(0, |k| 4096usize.div_ceil(k));
        let words = r
            .take(n * 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_le_bytes(*w))
            .collect::<Vec<_>>();
        let count = if bits == 0 && (states.is_none() || r.0.first() == Some(&10)) {
            1
        } else {
            usize::try_from(nbt::int(r)?)?
        };
        ensure!(
            count > 0 && count <= 1 << bits,
            "invalid palette size {count}"
        );
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            let id = if let Some(catalog) = states {
                let state = nbt::state(r)?;
                *catalog
                    .get(&state)
                    .with_context(|| format!("unsupported PNX state {state:?}"))?
            } else {
                let id = nbt::int(r)?;
                ensure!((0..=65535).contains(&id), "invalid biome ID");
                id
            };
            ids.push(id);
        }
        let p = Self { bits, words, ids };
        if count < 1 << bits {
            ensure!(
                (0..4096).all(|i| p.index(i) < count),
                "invalid PNX palette index"
            );
        }
        Ok(p)
    }
    fn index(&self, i: usize) -> usize {
        let Some(k) = 32usize.checked_div(self.bits) else {
            return 0;
        };
        (self.words[i / k] as usize >> (i % k * self.bits)) & ((1 << self.bits) - 1)
    }
    fn get(&self, i: usize) -> i32 {
        self.ids[self.index(i)]
    }
    fn send(&self, p: &mut Packet) {
        p.raw(&[(self.bits as u8) << 1 | 1]);
        for w in &self.words {
            p.raw(&w.to_le_bytes());
        }
        if self.bits != 0 {
            p.int(self.ids.len() as i32);
        }
        for &id in &self.ids {
            p.int(id);
        }
    }
}

#[derive(Default)]
pub(super) struct Column {
    pub(super) chests: Vec<Pos>,
    layers: std::collections::BTreeMap<i32, Vec<Palette>>,
    biomes: Vec<Option<Palette>>,
}
impl Column {
    pub(super) fn load(&mut self, key: &[u8], bytes: &[u8], catalog: &Catalog<'_>) -> Result<()> {
        let mut r = Reader(bytes);
        match key {
            [0x2f, y] => {
                let sy = i32::from(*y as i8);
                ensure!(
                    (-4..20).contains(&sy) && r.byte()? == 9,
                    "unsupported PNX subchunk"
                );
                let n = r.byte()?;
                ensure!(
                    (1..=2).contains(&n) && r.byte()? == *y,
                    "unexpected PNX layers or section Y"
                );
                let mut layers = Vec::new();
                for _ in 0..n {
                    let flags = r.byte()?;
                    layers.push(Palette::parse(&mut r, flags, Some(catalog))?);
                }
                ensure!(
                    self.layers.insert(sy, layers).is_none(),
                    "duplicate section"
                );
            }
            [0x2b] => {
                ensure!(self.biomes.is_empty(), "duplicate PNX biomes");
                r.take(512)?;
                for i in 0..24 {
                    let h = r.byte()?;
                    self.biomes.push(if h == 255 && i > 0 {
                        None
                    } else {
                        Some(Palette::parse(&mut r, h, None)?)
                    });
                }
            }
            _ => anyhow::bail!("unsupported PNX record"),
        }
        r.end()
    }
    pub(super) fn index_chests(&mut self, (cx, cz): Coords) {
        use crate::bedrock::inventory::containers::chests::chest;
        for (&sy, layers) in &self.layers {
            let p = &layers[0];
            if !p.ids.iter().any(|&v| chest(v)) {
                continue;
            }
            let ids: Vec<_> = p.ids.iter().map(|&v| chest(v)).collect();
            for k in 0i32..4096 {
                if ids[p.index(k as usize)] {
                    self.chests.push([
                        cx * 16 + (k >> 8),
                        sy * 16 + (k & 15),
                        cz * 16 + ((k >> 4) & 15),
                    ]);
                }
            }
        }
    }
    pub(super) fn complete(&self) -> bool {
        self.biomes.len() == 24
    }
    pub(super) fn biome_at(&self, pos: Pos) -> i32 {
        // A repeated section inherits the most recent explicit palette.
        let section = ((pos[1].clamp(-64, 319) + 64) >> 4) as usize;
        self.biomes[..=section]
            .iter()
            .rev()
            .flatten()
            .next()
            .map_or(1, |palette| {
                palette.get(super::super::super::index(pos) as usize)
            })
    }

    pub(super) fn get(&self, pos: Pos) -> i32 {
        self.layers.get(&(pos[1] >> 4)).map_or(AIR, |layers| {
            layers[0].get(super::super::super::index(pos) as usize)
        })
    }
    pub(super) fn encode(&self, p: &mut Packet, edits: Option<&Edits>) -> u32 {
        let highest = self
            .layers
            .keys()
            .next_back()
            .into_iter()
            .chain(edits.and_then(|e| e.keys().next_back()))
            .copied()
            .max()
            .unwrap_or(-5);
        for sy in -4..=highest {
            let layers = self.layers.get(&sy).map_or(&[][..], Vec::as_slice);
            if let Some(changes) = edits.and_then(|e| e.get(&sy)) {
                p.raw(&[8, layers.len().max(1) as u8]);
                for layer in 0..layers.len().max(1) {
                    let mut blocks =
                        std::array::from_fn(|i| layers.get(layer).map_or(AIR, |v| v.get(i)));
                    for &(index, id) in changes.iter() {
                        blocks[index as usize] = if layer == 0 { id } else { AIR };
                    }
                    for id in write_palette(p, &blocks, true) {
                        p.int(id);
                    }
                }
            } else {
                p.raw(&[8, layers.len() as u8]);
                for layer in layers {
                    layer.send(p);
                }
            }
        }
        for biome in &self.biomes {
            if let Some(b) = biome {
                b.send(p);
            } else {
                p.raw(&[255]);
            }
        }
        p.raw(&[0]);
        (highest + 5) as u32
    }
}
