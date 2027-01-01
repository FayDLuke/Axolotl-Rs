//! PNX material/Aquifer. Keep the 3×35×3 candidate grid private to one
//! generation call. Only evaluate fluid levels for centres near cavities.
use super::{
    climate::Climate,
    noise::{Normal, Random},
    random::position,
    Coords, Pos, SEA,
};
use std::collections::HashMap;
const DRY: i32 = -1_000_000;
const OFFSETS: [Coords; 13] = [
    (0, 0),
    (-2, -1),
    (-1, -1),
    (0, -1),
    (1, -1),
    (-3, 0),
    (-2, 0),
    (-1, 0),
    (1, 0),
    (-2, 1),
    (-1, 1),
    (0, 1),
    (1, 1),
];
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Material {
    Air,
    Water,
    Lava,
    Stone,
}
use Material::*;
#[derive(Clone, Copy)]
struct Fluid(i32, Material);
impl Fluid {
    fn at(self, y: i32) -> Material {
        if y < self.0 {
            self.1
        } else {
            Air
        }
    }
    fn global(y: i32) -> Self {
        if y < -54 {
            Self(-54, Lava)
        } else {
            Self(SEA, Water)
        }
    }
}
struct Cell {
    pos: Pos,
    status: Option<Fluid>,
}
pub(super) struct Aquifer<'a> {
    water: &'a [Normal; 4],
    climate: &'a Climate,
    heights: HashMap<Coords, i32>,
    cells: Vec<Cell>,
    origin: Coords,
    skip: i32,
}
impl<'a> Aquifer<'a> {
    pub fn new(seed: u64, climate: &'a Climate, water: &'a [Normal; 4], (cx, cz): Coords) -> Self {
        let mut cells = Vec::with_capacity(315);
        for y in -7..=27 {
            for z in cz - 1..=cz + 1 {
                for x in cx - 1..=cx + 1 {
                    let mut r = Random::new(position(seed ^ 0x4f9939f508, x, y, z));
                    let mut draw = |n: i32| (r.next() as i32 & i32::MAX) % n;
                    cells.push(Cell {
                        pos: [x * 16 + draw(10), y * 12 + draw(9), z * 16 + draw(10)],
                        status: None,
                    });
                }
            }
        }
        let mut a = Self {
            climate,
            water,
            heights: HashMap::new(),
            cells,
            origin: (cx - 1, cz - 1),
            skip: 0,
        };
        let mut max = -64;
        for x in -4..=6 {
            for z in -4..=6 {
                max = max.max(a.height(cx * 16 + x * 4, cz * 16 + z * 4));
            }
        }
        a.skip = ((max + 20).div_euclid(12) + 1) * 12 + 10;
        a
    }
    fn height(&mut self, x: i32, z: i32) -> i32 {
        *self
            .heights
            .entry((x, z))
            .or_insert_with(|| self.climate.column(x.into(), z.into()).preliminary())
    }
    fn fluid(&mut self, [x, y, z]: Pos) -> Fluid {
        let global = Fluid::global(y);
        let mut lowest = i32::MAX;
        let mut submerged = false;
        for (dx, dz) in OFFSETS {
            let h = self.height(x + dx * 16, z + dz * 16);
            let center = dx == 0 && dz == 0;
            if center && y - 12 > h + 8 {
                return global;
            }
            let fluid = Fluid::global(h + 8);
            if fluid.at(h + 8) != Air {
                if center {
                    submerged = true;
                }
                if y + 12 > h + 8 {
                    return fluid;
                }
            }
            lowest = lowest.min(h);
        }
        let col = self.climate.column(x.into(), z.into());
        let depth = col.base_depth - y as f64 / 128.;
        let factor = if submerged {
            (1. - (lowest + 8 - y) as f64 / 64.).clamp(0., 1.)
        } else {
            0.
        };
        let flooded = self.water[1]
            .sample(x.into(), y as f64 * 0.67, z.into())
            .clamp(-1., 1.);
        let cell = y.div_euclid(40);
        let level = if col.erosion < -0.225 && depth > 0.9 {
            DRY
        } else if flooded > 0.8 - 1.1 * factor {
            global.0
        } else if flooded > 0.4 - 1.2 * factor {
            let spread =
                self.water[2].sample((x >> 4).into(), cell as f64 * (5. / 7.), (z >> 4).into());
            lowest.min(cell * 40 + 20 + (spread * 10. / 3.).floor() as i32 * 3)
        } else {
            DRY
        };
        let hot = level <= -10
            && level != DRY
            && self.water[3]
                .sample((x >> 6).into(), cell.into(), (z >> 6).into())
                .abs()
                > 0.3;
        Fluid(level, if hot { Lava } else { global.1 })
    }
    fn status(&mut self, i: usize) -> Fluid {
        if let Some(f) = self.cells[i].status {
            return f;
        }
        let f = self.fluid(self.cells[i].pos);
        self.cells[i].status = Some(f);
        f
    }
    fn pressure(&self, [x, y, z]: Pos, a: Fluid, b: Fluid) -> f64 {
        if matches!((a.at(y), b.at(y)), (Lava, Water) | (Water, Lava)) {
            return 2.;
        }
        if a.0 == b.0 {
            return 0.;
        }
        let above = (2 * y + 1 - a.0 - b.0) as f64 * 0.5;
        let edge = (a.0 - b.0).abs() as f64 * 0.5 - above.abs();
        let gradient = if above > 0. {
            edge / if edge > 0. { 1.5 } else { 2.5 }
        } else {
            (3. + edge) / if edge > -3. { 3. } else { 10. }
        };
        let noise = if gradient.abs() <= 2. {
            self.water[0].sample(x.into(), y as f64 * 0.5, z.into())
        } else {
            0.
        };
        2. * (noise + gradient)
    }
    pub fn resolve(&mut self, pos @ [x, y, z]: Pos, d: f64) -> Material {
        if y < -54 || y > self.skip {
            return Fluid::global(y).at(y);
        }
        let gx = ((x - 5) >> 4) - self.origin.0;
        let gy = (y + 1).div_euclid(12) + 7;
        let gz = ((z - 5) >> 4) - self.origin.1;
        let mut near = [(i32::MAX, 0); 3];
        for a in gx..=gx + 1 {
            for b in gy - 1..=gy + 1 {
                for c in gz..=gz + 1 {
                    let i = (9 * b + 3 * c + a) as usize;
                    let [u, v, w] = self.cells[i].pos;
                    let mut next = ((x - u).pow(2) + (y - v).pow(2) + (z - w).pow(2), i);
                    for p in &mut near {
                        if next.0 <= p.0 {
                            std::mem::swap(p, &mut next);
                        }
                    }
                }
            }
        }
        let sim = |a: usize, b: usize| 1. - (near[b].0 - near[a].0) as f64 / 25.;
        let a = self.status(near[0].1);
        let fluid = a.at(y);
        let s = sim(0, 1);
        if s <= 0. || (fluid == Water && y == -54) {
            return fluid;
        }
        let b = self.status(near[1].1);
        if d + s * self.pressure(pos, a, b) > 0. {
            return Stone;
        }
        let c = self.status(near[2].1);
        for (i, first) in [(0, a), (1, b)] {
            let t = sim(i, 2);
            if t > 0. && d + s * t * self.pressure(pos, first, c) > 0. {
                return Stone;
            }
        }
        fluid
    }
}
