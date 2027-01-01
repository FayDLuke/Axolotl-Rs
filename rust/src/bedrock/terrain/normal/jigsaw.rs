//! Village assembly using the local PNX registry. The plan depends only on
//! the region seed and the original templates, never on loaded neighbours.
mod registry;
use super::{offset, random::Mt, surface::block, Chunk, Coords, Pos, AIR, MIN};
use registry::{normalize, Rotated, VOID};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

type Pools = HashMap<String, Vec<String>>;
pub(in crate::bedrock::terrain) struct Villages {
    pieces: HashMap<String, Arc<Template>>,
    pools: HashMap<String, Pools>,
    pub(super) range: i32,
    plans: Mutex<HashMap<Coords, Arc<Vec<Piece>>>>,
}
struct Template {
    size: Pos,
    blocks: Vec<u8>,
    ids: Vec<Rotated>,
    sockets: Vec<Socket>,
    road: bool,
    decor: bool,
    raised: bool,
    loot: Option<&'static str>,
}
struct Socket {
    pos: Pos,
    face: usize,
    top: usize,
    name: String,
    pool: String,
    target: String,
    rollable: bool,
    placement: i32,
    selection: i32,
    final_state: Rotated,
}
const SIDE: [Pos; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];
fn rotate_face(mut f: usize, turn: u8) -> usize {
    for _ in 0..turn {
        f = [0, 1, 4, 5, 3, 2][f];
    }
    f
}
fn rotate([x, y, z]: Pos, [w, _, d]: Pos, r: u8) -> Pos {
    match r {
        0 => [x, y, z],
        1 => [z, y, w - 1 - x],
        2 => [w - 1 - x, y, d - 1 - z],
        _ => [d - 1 - z, y, x],
    }
}
fn shuffle<T>(values: &mut [T], rng: &mut Mt) {
    for i in (1..values.len()).rev() {
        values.swap(i, (rng.next() % (i as u32 + 1)) as usize);
    }
}
impl Template {
    fn ordered(&self, rng: &mut Mt) -> Vec<&Socket> {
        let mut list = self.sockets.iter().collect::<Vec<_>>();
        shuffle(&mut list, rng);
        list.sort_by_key(|s| std::cmp::Reverse(s.selection));
        list
    }
}
// Delay the elevation query until the piece actually intersects a requested
// chunk. Roads have independent column heights, houses use rigid transforms.
struct Piece {
    template: Arc<Template>,
    origin: Pos,
    anchor: Coords,
    turn: u8,
}
impl Piece {
    fn at(&self, pos: Pos) -> Pos {
        let p = rotate(pos, self.template.size, self.turn);
        std::array::from_fn(|i| self.origin[i] + p[i])
    }
    fn bounds(&self) -> [i32; 4] {
        let [x, _, z] = self.origin;
        let [a, _, b] = self.template.size;
        let (w, d) = if self.turn.is_multiple_of(2) {
            (a, b)
        } else {
            (b, a)
        };
        [x, z, x + w, z + d]
    }
    fn intersects(&self, [x, z, u, v]: [i32; 4]) -> bool {
        let [a, b, c, d] = self.bounds();
        a < u && b < v && x < c && z < d
    }
    // The parent is exempt from the village XZ bounding-box exclusion,
    // but a new piece still cannot overwrite a populated parent cell.
    fn occupied(&self, x: i32, y: i32, z: i32) -> bool {
        let [a, b, c, d] = self.bounds();
        let [w, h, _] = self.template.size;
        let [u, v, t] = rotate(
            [x - a, y - self.origin[1], z - b],
            [c - a, h, d - b],
            (4 - self.turn) % 4,
        );
        let id = self.template.blocks[(u + w * (v + h * t)) as usize];
        self.template.ids[id as usize][0] != VOID
    }
    fn overlaps_parent(&self, parent: &Piece) -> bool {
        let [a, b, c, d] = self.bounds();
        let [x, z, u, v] = parent.bounds();
        let low = self.origin[1].max(parent.origin[1]);
        let high = (self.origin[1] + self.template.size[1])
            .min(parent.origin[1] + parent.template.size[1]);
        for i in a.max(x)..c.min(u) {
            for k in b.max(z)..d.min(v) {
                for j in low..high {
                    if self.occupied(i, j, k) && parent.occupied(i, j, k) {
                        return true;
                    }
                }
            }
        }
        false
    }
    fn joint(&self, s: &Socket) -> Pos {
        let mut p = self.at(s.pos);
        if self.template.road {
            p[1] = 1;
        }
        p
    }
}
fn loot(name: &str) -> Option<&'static str> {
    if !name.contains("/houses/") {
        return None;
    }
    for (key, table) in [
        ("armorer", "ARMORER"),
        ("butcher", "BUTCHER"),
        ("cartographer", "CARTOGRAPHER"),
        ("fletcher", "FLETCHER"),
        ("mason", "MASON"),
        ("shepherd", "SHEPHERD"),
        ("tannery", "TANNERY"),
        ("temple", "TEMPLE"),
        ("tool_smith", "TOOLSMITH"),
        ("toolsmith", "TOOLSMITH"),
        ("weapon_smith", "WEAPONSMITH"),
        ("weaponsmith", "WEAPONSMITH"),
    ] {
        if name.contains(key) {
            return Some(table);
        }
    }
    if !["small_house_", "medium_house_", "big_house_"]
        .iter()
        .any(|s| name.contains(s))
    {
        return None;
    }
    match name.split('/').nth(1)? {
        "desert" => Some("DESERT_HOUSE"),
        "savanna" => Some("SAVANNA_HOUSE"),
        "snowy" => Some("SNOWY_HOUSE"),
        "taiga" => Some("TAIGA_HOUSE"),
        "plains" => Some("PLAINS_HOUSE"),
        _ => None,
    }
}

struct Assembly<'a> {
    registry: &'a Villages,
    pools: &'a Pools,
    rng: Mt,
    pieces: Vec<Piece>,
    connected: HashSet<Pos>,
    budget: usize,
}
impl Assembly<'_> {
    fn child(&mut self, index: usize, s: &Socket) -> Option<(Piece, Pos)> {
        let parent = &self.pieces[index];
        let joint = parent.joint(s);
        let front = rotate_face(s.face, parent.turn);
        let top = rotate_face(s.top, parent.turn);
        let target: Pos = std::array::from_fn(|i| joint[i] + SIDE[front][i]);
        if self.connected.contains(&target) {
            return None;
        }
        let pool = self.pools.get(&s.pool)?;
        let mut order: Vec<_> = pool.iter().collect();
        shuffle(&mut order, &mut self.rng);
        for entry in order {
            let name = normalize(entry);
            if name.is_empty() || name == "empty" {
                return None;
            }
            let Some(t) = self.registry.pieces.get(name) else {
                continue;
            };
            let mut rotations = [0, 1, 2, 3];
            shuffle(&mut rotations, &mut self.rng);
            for turn in rotations {
                self.budget = self.budget.checked_sub(1)?;
                let Some(other) = t.ordered(&mut self.rng).into_iter().find(|other| {
                    other.name == s.target
                        && rotate_face(other.face, turn) == (front ^ 1)
                        && (s.rollable || rotate_face(other.top, turn) == top)
                }) else {
                    continue;
                };
                let offset = rotate(other.pos, t.size, turn);
                let mut origin = std::array::from_fn(|i| target[i] - offset[i]);
                let mut anchor = if parent.template.road {
                    (joint[0], joint[2])
                } else {
                    parent.anchor
                };
                if t.decor {
                    anchor = (origin[0], origin[2]);
                    origin[1] = 1 + i32::from(t.raised);
                }
                let child = Piece {
                    template: t.clone(),
                    origin,
                    turn,
                    anchor,
                };
                if self
                    .pieces
                    .iter()
                    .enumerate()
                    .any(|(i, old)| i != index && old.intersects(child.bounds()))
                    || child.overlaps_parent(parent)
                {
                    continue;
                }
                return Some((child, target));
            }
        }
        None
    }

    fn finish(mut self) -> Vec<Piece> {
        let mut pending: Vec<(usize, usize, i32)> = vec![(0, 0, 0)];
        while !pending.is_empty() && self.budget > 0 && self.pieces.len() < 512 {
            let (index, depth, _) = pending.remove(0);
            let t = self.pieces[index].template.clone();
            for joint in t.ordered(&mut self.rng) {
                let pos = self.pieces[index].joint(joint);
                if self.connected.contains(&pos) {
                    continue;
                }
                if let Some((piece, neighbor)) = self.child(index, joint) {
                    self.connected.insert(pos);
                    self.connected.insert(neighbor);
                    if depth + 1 < 7 {
                        let i = pending.partition_point(|&(_, _, p)| p >= joint.placement);
                        pending.insert(i, (self.pieces.len(), depth + 1, joint.placement));
                    }
                    self.pieces.push(piece);
                    if self.pieces.len() >= 512 || self.budget == 0 {
                        break;
                    }
                }
            }
        }
        self.pieces
    }
}

impl Villages {
    fn assemble(&self, (x, z): Coords, biome: u8, mut rng: Mt) -> Vec<Piece> {
        let style = match biome {
            2 => "desert",
            35 => "savanna",
            5 => "taiga",
            12 | 30 => "snowy",
            _ => "plains",
        };
        let pools = &self.pools[style];
        let roots = &pools[&format!("village/{style}/town_centers")];
        let turn = (rng.next() % 4) as u8;
        let key = &roots[rng.next() as usize % roots.len()];
        let Some(template) = self.pieces.get(normalize(key)) else {
            return Vec::new();
        };
        let root = Piece {
            template: template.clone(),
            origin: [x * 16, 0, z * 16],
            anchor: (x * 16 + 7, z * 16 + 7),
            turn,
        };
        Assembly {
            registry: self,
            pools,
            rng,
            pieces: vec![root],
            connected: HashSet::new(),
            budget: 250_000,
        }
        .finish()
    }
    pub(super) fn place(
        &self,
        c: &mut Chunk,
        key: Coords,
        start: Coords,
        biome: u8,
        rng: Mt,
        mut height: impl FnMut(Coords) -> i32,
    ) {
        let plan = {
            let mut plans = self.plans.lock().unwrap();
            if plans.len() >= 32 && !plans.contains_key(&start) {
                plans.clear();
            }
            plans
                .entry(start)
                .or_insert_with(|| Arc::new(self.assemble(start, biome, rng)))
                .clone()
        };
        let (x, z) = (key.0 * 16, key.1 * 16);
        for piece in plan
            .iter()
            .filter(|piece| piece.intersects([x, z, x + 16, z + 16]))
        {
            let base = if piece.template.road {
                0
            } else {
                height(piece.anchor)
            };
            piece.draw(c, x, z, base);
        }
    }
}
impl Piece {
    fn draw(&self, c: &mut Chunk, x: i32, z: i32, base: i32) {
        let t = &self.template;
        let [w, h, d] = t.size;
        let rotation = self.turn as usize;
        let chest = block("chest");
        let paths = [block("grass_path"), block("grass_block")];
        let local = |pos| {
            let [u, y, v] = self.at(pos);
            ((x..x + 16).contains(&u) && (z..z + 16).contains(&v)).then_some((
                (u - x) as usize,
                y + base,
                (v - z) as usize,
            ))
        };
        for k in 0..d {
            for i in 0..w {
                let Some((a, y0, b)) = local([i, 0, k]) else {
                    continue;
                };
                for j in 0..h {
                    let idx = (i + w * (j + h * k)) as usize;
                    let id = t.ids[t.blocks[idx] as usize][rotation];
                    if id == VOID || (t.decor && id == AIR as u16) {
                        continue;
                    }
                    let mut y = y0 + j;
                    if t.road {
                        if !paths.contains(&id) {
                            continue;
                        }
                        y = c.ground[a * 16 + b];
                        for clear in y + 1..=(y + 2).min(319) {
                            c.blocks[offset(a, clear, b)] = AIR as u16;
                        }
                    }
                    if !(MIN..320).contains(&y) {
                        continue;
                    }
                    let index = offset(a, y, b);
                    c.blocks[index] = id;
                    if id == chest {
                        if let Some(table) = t.loot {
                            c.loot.push((index, table));
                        }
                    }
                }
            }
        }
        for socket in &t.sockets {
            let Some((a, mut y, b)) = local(socket.pos) else {
                continue;
            };
            if t.road {
                y = c.ground[a * 16 + b] + 1;
            }
            let id = socket.final_state[rotation];
            if (MIN..320).contains(&y) && id != VOID {
                c.blocks[offset(a, y, b)] = id;
            }
        }
    }
}

#[cfg(test)]
pub(in crate::bedrock::terrain) mod tests;
