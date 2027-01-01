//! Terrain-aware walking, adapted from PowerNukkitX SimpleFlatAStarRouteFinder
//! and WalkingPosEvaluator. Only plan when direct movement is blocked.
//! Search a bounded number of positions, then validate movement live at each tick.
use super::{Animal, Point, Pos};
use crate::bedrock::{inventory::Item, world::AIR, Terrain};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
    sync::LazyLock,
};

const SEARCH_LIMIT: usize = 100;
const DIRECT: u32 = 10;
const DIAGONAL: u32 = 14;
const SIDES: [[i32; 2]; 4] = [[1, 0], [0, 1], [-1, 0], [0, -1]];

pub(super) fn tall(block: i32) -> bool {
    static BARRIERS: LazyLock<HashSet<i32>> = LazyLock::new(|| {
        Item::block_names()
            .filter_map(|(id, name)| {
                ["_fence", "_fence_gate", "_wall"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
                    .then_some(id)
            })
            .collect()
    });
    block != AIR && BARRIERS.contains(&block)
}

fn estimate([x, y, z]: Pos, [a, b, c]: Pos) -> u32 {
    let dx = x.abs_diff(a);
    let dz = z.abs_diff(c);
    DIRECT * dx.abs_diff(dz) + DIAGONAL * dx.min(dz) + y.abs_diff(b) * 2
}

// Grounded, block-centred waypoints. Even the widest supported animal
// fits inside a single column. Check both ends of vertical transitions.
fn neighbor(
    get: &impl Fn(Pos) -> i32,
    [x, y, z]: Pos,
    [dx, dz]: [i32; 2],
    height: i32,
) -> Option<Pos> {
    let (a, c) = (x + dx, z + dz);
    // A walkable neighbour is at most one block up or three down.
    let floor = (y - 4..=y).rev().find(|&h| get([a, h, c]) != AIR)?;
    let next = floor + 1;
    if crate::bedrock::fluids::liquid(get([a, floor, c]))
        == Some(crate::bedrock::fluids::Fluid::Lava)
    {
        return None;
    }
    if next < -64 || next + height > 320 || tall(get([a, floor, c])) {
        return None;
    }
    if next > y && get([x, y + height, z]) != AIR {
        return None;
    }
    if (next..next.max(y) + height).any(|h| get([a, h, c]) != AIR) {
        return None;
    }
    Some([a, next, c])
}

fn find(get: &impl Fn(Pos) -> i32, start: Pos, goal: Pos, height: i32) -> Vec<Pos> {
    let mut open = BinaryHeap::new();
    let mut reached = HashMap::new();
    let mut nearest = start;
    let initial = estimate(start, goal);
    open.push(Reverse((initial, initial, 0, start)));
    reached.insert(start, (0, start));
    let mut budget = SEARCH_LIMIT;
    while let Some(Reverse((_, h, cost, pos))) = open.pop() {
        if reached[&pos].0 != cost {
            continue;
        }
        if h < estimate(nearest, goal) {
            nearest = pos;
        }
        budget -= 1;
        if pos == goal || budget == 0 {
            break;
        }
        let mut offer = |next: Pos, step: u32| {
            let g = cost + step + pos[1].abs_diff(next[1]) * 2;
            if reached.get(&next).is_some_and(|&(old, _)| old <= g) {
                return;
            }
            let h = estimate(next, goal);
            reached.insert(next, (g, pos));
            open.push(Reverse((g + h, h, g, next)));
        };
        let mut flat = [false; 4];
        for (i, dir) in SIDES.into_iter().enumerate() {
            if let Some(next) = neighbor(get, pos, dir, height) {
                flat[i] = next[1] == pos[1];
                offer(next, DIRECT);
            }
        }
        for (i, [dx, dz]) in SIDES.into_iter().enumerate() {
            let j = (i + 1) % 4;
            if !flat[i] || !flat[j] {
                continue;
            }
            let [a, c] = SIDES[j];
            if let Some(next) = neighbor(get, pos, [dx + a, dz + c], height) {
                if next[1] == pos[1] {
                    offer(next, DIAGONAL);
                }
            }
        }
    }
    let mut path = Vec::new();
    while nearest != start {
        path.push(nearest);
        nearest = reached[&nearest].1;
    }
    // Re-centre before rounding the first corner, especially if a wide
    // animal walked all the way to the edge of its current block.
    if !path.is_empty() {
        path.push(start);
    }
    path
}

#[derive(Default)]
pub(super) struct Route {
    nodes: Vec<Pos>,
    goal: Pos,
    retry: u8,
}

impl Route {
    pub(super) fn reset(&mut self) {
        self.nodes.clear();
        self.retry = 0;
    }
    pub(super) fn waypoint(&mut self, position: Point, goal: Point) -> Option<[f32; 2]> {
        self.retry = self.retry.saturating_sub(1);
        if estimate(self.goal, goal.map(|f| f.floor() as i32)) >= 20 {
            self.reset();
        }
        let [x, _, z] = position;
        while let Some(&[a, _, c]) = self.nodes.last() {
            let (px, pz) = (a as f32 + 0.5, c as f32 + 0.5);
            if (px - x).hypot(pz - z) > 0.025 {
                return Some([px, pz]);
            }
            self.nodes.pop();
        }
        None
    }
}

impl Animal {
    pub(super) fn reroute(&mut self, terrain: &Terrain) {
        self.motion.stop();
        let Some(goal) = self.motion.goal else { return };
        if self.seat.drive.is_some() || self.motion.route.retry > 0 {
            return;
        }
        let start = self.block();
        let end = goal.map(|v| v.floor() as i32);
        let height = self.clearance().ceil() as i32;
        let nodes = terrain.read_blocks(|get| find(&get, start, end, height));
        self.motion.route = Route {
            nodes,
            goal: end,
            retry: 15,
        };
    }
}
