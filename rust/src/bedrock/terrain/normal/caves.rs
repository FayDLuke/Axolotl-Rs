//! OverworldCavesDensity and DensityOreVeins. Only interpolate fields marked
//! interpolated in PNX. In particular, abs(noodle) comes after interpolation.
use super::{
    climate::Column,
    noise::{lerp, Normal, Random},
    random::{position, Mt},
};

pub(super) type Field = [f64; 8];
pub(super) struct Fields {
    pub water: [Normal; 4],
    pillars: [Normal; 3],
    flat: [Normal; 4],
    tunnels: [Normal; 4],
    rough: [Normal; 2],
    entrance: Normal,
    layer: Normal,
    cheese: Normal,
    noodles: [Normal; 4],
    veins: [Normal; 4],
    ore_seed: u64,
}
fn slide(y: f64, d: f64) -> f64 {
    let top = lerp(-0.078125, d, ((256. - y) / 16.).clamp(0., 1.));
    lerp(0.1171875, top, ((y + 64.) / 24.).clamp(0., 1.))
}
impl Column {
    pub(super) fn preliminary(&self) -> i32 {
        let upper = ((self.base_depth - 0.2734375 / self.factor) * 128.)
            .clamp(-40., 320.)
            .floor() as i32;
        let mut y = (upper.div_euclid(8) * 8).min(319);
        while y > -64 {
            let d = (self.base_depth - y as f64 / 128.) * self.factor;
            if slide(y.into(), ((4. * d).max(d) - 0.703125).clamp(-64., 64.)) > 0.390625 {
                return y;
            }
            y -= 8;
        }
        -64
    }
}
impl Fields {
    pub fn new(seed: u64) -> Self {
        let mut r = Random::new(seed);
        for _ in 0..7 {
            r.next();
        }
        let mut n = |i, amps: &[f64]| Normal::new(&mut r, i, amps);
        let water = [
            n(3, &[1.; 3]),
            n(7, &[1., 1., 0., 1.]),
            n(5, &[1.; 3]),
            n(1, &[1.; 2]),
        ];
        let pillars = [n(7, &[1.; 2]), n(8, &[1.]), n(8, &[1.])];
        let flat = [7, 8, 11, 11].map(|i| n(i, &[1.]));
        let tunnels = [7, 7, 11, 8].map(|i| n(i, &[1.]));
        let rough = [n(5, &[1.]), n(8, &[1.])];
        let entrance = n(7, &[0.4f32 as f64, 0.5, 1.]);
        let layer = n(8, &[1.]);
        let cheese = n(8, &[0.5, 1., 2., 1., 2., 1., 0., 2., 0.]);
        let noodles = [8, 8, 7, 7].map(|i| n(i, &[1.]));
        let veins = [8, 7, 7, 5].map(|i| n(i, &[1.]));
        Self {
            water,
            pillars,
            flat,
            tunnels,
            rough,
            entrance,
            layer,
            cheese,
            noodles,
            veins,
            ore_seed: r.next(),
        }
    }
    pub fn corner(&self, x: f64, y: f64, z: f64, slope: f64) -> Field {
        let noise = |n: &Normal, xz: f64, h: f64| n.sample(x * xz, y * h, z * xz);
        let plain = |n: &Normal| noise(n, 1., 1.);
        let scaled = |n: &Normal, r: f64| r * n.sample(x / r, y / r, z / r).abs();
        let rough = -0.05 * (1. + plain(&self.rough[1])) * (plain(&self.rough[0]).abs() - 0.4);
        let v = noise(&self.tunnels[2], 2., 1.);
        let r = if v < -0.5 {
            0.75
        } else if v < 0. {
            1.
        } else if v < 0.5 {
            1.5
        } else {
            2.
        };
        let tunnels = scaled(&self.tunnels[0], r).max(scaled(&self.tunnels[1], r))
            - 0.0765
            - 0.0115 * plain(&self.tunnels[3]);
        let entrance =
            (noise(&self.entrance, 0.75, 0.5) + 0.37 + 0.3 * ((30. - y) / 40.).clamp(0., 1.))
                .min(rough + tunnels.clamp(-1., 1.));
        let cave = if slope < 1.5625 {
            slope.min(5. * entrance)
        } else {
            let v = noise(&self.flat[2], 2., 1.);
            let r = if v < -0.75 {
                0.5
            } else if v < -0.5 {
                0.75
            } else if v < 0.5 {
                1.
            } else if v < 0.75 {
                2.
            } else {
                3.
            };
            let thickness = -0.95 - 0.35 * noise(&self.flat[3], 2., 1.);
            let elevation =
                ((8. * noise(&self.flat[1], 1., 0.) - y / 8.).abs() + thickness).powi(3);
            let passage = (scaled(&self.flat[0], r) + 0.083 * thickness)
                .max(elevation)
                .clamp(-1., 1.)
                + rough;
            let pillar = (2. * noise(&self.pillars[0], 25., 0.3) - 1. - plain(&self.pillars[1]))
                * (0.55 * (1. + plain(&self.pillars[2]))).powi(3);
            let cheese = 4. * noise(&self.layer, 1., 8.).powi(2)
                + (0.27 + noise(&self.cheese, 1., 2. / 3.)).clamp(-1., 1.)
                + (1.5 - 0.64 * slope).clamp(0., 0.5);
            let d = cheese.min(entrance).min(passage);
            if pillar < 0.03 {
                d
            } else {
                d.max(pillar)
            }
        };
        let mut out = [slide(y, cave), -1., 0., 0., 0., 0., 0., 0.];
        if y >= -60. {
            out[1] = plain(&self.noodles[0]);
            out[2] = -0.075 - 0.025 * plain(&self.noodles[1]);
            out[3] = noise(&self.noodles[2], 8. / 3., 8. / 3.);
            out[4] = noise(&self.noodles[3], 8. / 3., 8. / 3.);
            if y <= 50. {
                out[5] = noise(&self.veins[0], 1.5, 1.5);
                out[6] = noise(&self.veins[1], 4., 4.);
                out[7] = noise(&self.veins[2], 4., 4.);
            }
        }
        out
    }
    pub fn vein(&self, x: i32, y: i32, z: i32, f: &Field) -> Option<(usize, usize)> {
        let (kind, min, max) = if f[5] > 0. { (0, 0, 50) } else { (1, -60, -8) };
        let edge = (max - y).min(y - min);
        let w = f[5].abs();
        if edge < 0
            || w - 0.2 * (1. - edge.min(20) as f64 / 20.) < 0.4f32 as f64
            || f[6].abs().max(f[7].abs()) >= 0.08
        {
            return None;
        }
        let mut r = Mt::nukkit(position(self.ore_seed, x, y, z));
        if r.float() > 0.7 {
            return None;
        }
        let richness = (w - 0.3).clamp(0.1, 0.3);
        let material = if (r.float() as f64) < richness
            && self.veins[3].sample(x.into(), y.into(), z.into()) > -0.3f32 as f64
        {
            usize::from(r.float() < 0.02)
        } else {
            2
        };
        Some((kind, material))
    }
}
pub(super) fn density(f: &Field) -> f64 {
    let d = (0.64 * f[0]).clamp(-1., 1.);
    let d = d / 2. - d.powi(3) / 24.;
    if f[1] < 0. {
        d
    } else {
        d.min(f[2] + 1.5 * f[3].abs().max(f[4].abs()))
    }
}

#[test]
fn java_cave_density_at_lattice_points() {
    // PowerNukkitX 9ac06e126 OverworldCavesDensity.finalDensity with
    // constant slopedCheese evaluated directly at cell corners (no lerp).
    let fields = Fields::new(1977);
    for (slope, i, expected) in [
        (0.35, -7, 0.06225260243209876),
        (0.35, -4, 0.11153169066666666),
        (2.5, -7, -0.0037133961273212676),
        (2.5, -4, 0.10024858650456836),
        (2.5, -1, 0.14977776981729243),
        (2.5, 2, -0.004260913603200581),
        (2.5, 5, -0.0227684463371642),
    ] {
        let x = i as f64 * 16.;
        let actual = density(&fields.corner(x, x / 2., -2. * x, slope));
        assert!(
            (actual - expected).abs() < 1e-10,
            "{i} expected {expected}, got {actual}"
        );
    }
}
