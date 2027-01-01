//! Read the little-endian, fixed-width NBT used by LevelDBChunkSerializer.
//! Values borrowed from the input retain their tag widths. State maps are
//! compared by key, independently of compound ordering or storage version.
use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Hash, PartialEq, Eq)]
pub(super) struct State<'a>(&'a str, Fields<'a>);
impl State<'_> {
    pub(super) fn open(&self) -> bool {
        matches!(self.1.get("open_bit"), Some((1, [1])))
    }
    pub(super) fn name(&self) -> &str {
        self.0
    }
}
type Fields<'a> = BTreeMap<&'a str, (u8, &'a [u8])>;

pub(super) fn int(r: &mut Reader<'_>) -> Result<i32> {
    Ok(i32::from_le_bytes(r.take(4)?.try_into()?))
}
fn string<'a>(r: &mut Reader<'a>) -> Result<&'a str> {
    let len = u16::from_le_bytes(r.take(2)?.try_into()?);
    Ok(std::str::from_utf8(r.take(len.into())?)?)
}
fn skip(r: &mut Reader<'_>, tag: u8, depth: u8) -> Result<()> {
    ensure!(depth < 32, "nested PNX NBT exceeds depth limit");
    match tag {
        1..=6 => {
            r.take([0, 1, 2, 4, 8, 4, 8][tag as usize])?;
        }
        7 | 11 | 12 => {
            let count = usize::try_from(int(r)?)?;
            let width = match tag {
                7 => 1,
                11 => 4,
                _ => 8,
            };
            r.take(count.checked_mul(width).context("NBT length overflow")?)?;
        }
        8 => {
            let n = u16::from_le_bytes(r.take(2)?.try_into()?);
            r.take(n.into())?;
        }
        9 => {
            let kind = r.byte()?;
            let count = usize::try_from(int(r)?)?;
            ensure!(count <= r.0.len(), "truncated NBT list");
            for _ in 0..count {
                skip(r, kind, depth + 1)?;
            }
        }
        10 => loop {
            let kind = r.byte()?;
            if kind == 0 {
                break;
            }
            string(r)?;
            skip(r, kind, depth + 1)?;
        },
        _ => anyhow::bail!("unknown NBT type {tag}"),
    }
    Ok(())
}

fn compound<'a>(r: &mut Reader<'a>) -> Result<Fields<'a>> {
    let mut fields = Fields::new();
    loop {
        let tag = r.byte()?;
        if tag == 0 {
            return Ok(fields);
        }
        let key = string(r)?;
        let start = r.0;
        skip(r, tag, 0)?;
        ensure!(
            fields.len() < 4096
                && fields
                    .insert(key, (tag, &start[..start.len() - r.0.len()]))
                    .is_none(),
            "invalid PNX field {key}"
        );
    }
}
fn root<'a>(r: &mut Reader<'a>) -> Result<Fields<'a>> {
    ensure!(r.byte()? == 10, "expected NBT compound");
    string(r)?;
    compound(r)
}
fn field<'a>(map: &Fields<'a>, name: &str, kind: u8) -> Result<&'a [u8]> {
    map.get(name)
        .filter(|v| v.0 == kind)
        .map(|v| v.1)
        .with_context(|| format!("missing or mistyped PNX field {name}"))
}

pub(super) fn state<'a>(r: &mut Reader<'a>) -> Result<State<'a>> {
    let map = root(r)?;
    let name = string(&mut Reader(field(&map, "name", 8)?))?;
    let properties = compound(&mut Reader(field(&map, "states", 10)?))?;
    Ok(State(name, properties))
}
pub(super) fn header(data: &[u8]) -> Result<(i64, Pos)> {
    let mut r = Reader(data);
    ensure!(
        int(&mut r)? > 0 && int(&mut r)? as usize == r.0.len(),
        "invalid PNX level.dat"
    );
    let map = root(&mut r)?;
    r.end()?;
    let seed = i64::from_le_bytes(field(&map, "RandomSeed", 4)?.try_into()?);
    let axis = |k| int(&mut Reader(field(&map, k, 3)?));
    let spawn = [axis("SpawnX")?, axis("SpawnY")?, axis("SpawnZ")?];
    ensure!(
        crate::bedrock::world::valid_spawn(spawn),
        "invalid PNX spawn {spawn:?}"
    );
    Ok((seed, spawn))
}

pub(super) fn containers(world: &mut Snapshot, coord: Coords, data: &[u8]) -> Result<usize> {
    use crate::bedrock::inventory::{Item, Stack};
    let mut r = Reader(data);
    let mut unsupported = 0;
    while !r.0.is_empty() {
        let tile = root(&mut r)?;
        let Some(&(9, contents)) = tile.get("Items") else {
            unsupported += 1;
            continue;
        };
        let axis = |k| int(&mut Reader(field(&tile, k, 3)?));
        let pos = [axis("x")?, axis("y")?, axis("z")?];
        ensure!(
            coords(pos) == coord && (-64..320).contains(&pos[1]),
            "bad PNX block entity position"
        );
        let Some(kind @ (Container::Chest | Container::Barrel | Container::Shulker)) =
            Container::at(world.get(pos))
        else {
            unsupported += 1;
            continue;
        };
        let mut list = Reader(contents);
        let tag = list.byte()?;
        let n = usize::try_from(int(&mut list)?)?;
        ensure!(
            n <= 27 && (tag == 10 || n == 0),
            "unexpected PNX inventory size"
        );
        let mut slots = std::array::from_fn(|_| Stack::default());
        for _ in 0..n {
            let stack = compound(&mut list)?;
            let count = field(&stack, "Count", 1)?[0];
            if count == 0 {
                continue;
            }
            let i = usize::from(field(&stack, "Slot", 1)?[0]);
            ensure!(
                i < slots.len() && slots[i].count == 0,
                "duplicate or invalid slot"
            );
            let Some(&(8, raw)) = stack.get("Name") else {
                unsupported += 1;
                continue;
            };
            let name = string(&mut Reader(raw))?;
            let Some(item) = Item::by_name(name) else {
                unsupported += 1;
                continue;
            };
            if count > item.limit()
                || stack
                    .get("Damage")
                    .is_some_and(|(_, v)| v.iter().any(|&x| x != 0))
                || stack.get("tag").is_some_and(|(_, v)| *v != [0])
            {
                unsupported += 1;
                continue;
            }
            slots[i] = Stack::loose(item, count);
        }
        let value = Contents::from_loot(slots);
        if !value.empty() {
            let value = Contents::load(value.save()?, kind)?;
            ensure!(
                world
                    .initial
                    .entry(coord)
                    .or_default()
                    .insert(pos, value)
                    .is_none(),
                "duplicate container"
            );
        }
    }
    Ok(unsupported)
}
