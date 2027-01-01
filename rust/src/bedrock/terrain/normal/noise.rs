//! PowerNukkitX Xoroshiro128, PerlinNoiseSampler, NormalNoise and
//! DensityBase3dNoise. See rust/POWERNUKKITX.md for source and license.
pub(super) struct Random {
    seed: u64,
    a: u64,
    b: u64,
}
pub(super) fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}
impl Random {
    pub fn new(seed: u64) -> Self {
        let step = 0x9e3779b97f4a7c15;
        Self {
            seed,
            a: mix(seed.wrapping_add(step)),
            b: mix(seed.wrapping_add(step).wrapping_add(step)),
        }
    }
    pub fn next(&mut self) -> u64 {
        let result = self
            .a
            .wrapping_add(self.b)
            .rotate_left(17)
            .wrapping_add(self.a);
        let b = self.b ^ self.a;
        self.a = self.a.rotate_left(49) ^ b ^ (b << 21);
        self.b = b.rotate_left(28);
        result
    }
    fn skip(&mut self) {
        // PNX advances the stored seed with LCG.JAVA.combine(262).
        let mut s = self.seed;
        for _ in 0..262 {
            s = s.wrapping_mul(25214903917).wrapping_add(11) & ((1 << 48) - 1);
        }
        *self = Self::new(s);
    }
}
struct Perlin {
    origin: [f64; 3],
    perm: [u8; 256],
}
pub(super) fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + t * (b - a)
}
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6. - 15.) + 10.)
}
fn grad(h: usize, x: f64, y: f64, z: f64) -> f64 {
    let u = if h < 8 { x } else { y };
    let v = if h < 4 {
        y
    } else if h == 12 || h == 14 {
        x
    } else {
        z
    };
    (if h & 1 == 0 { u } else { -u }) + (if h & 2 == 0 { v } else { -v })
}
impl Perlin {
    fn new(r: &mut Random) -> Self {
        let origin = std::array::from_fn(|_| (r.next() >> 11) as f64 / (1u64 << 45) as f64);
        let mut perm = std::array::from_fn(|i| i as u8);
        for i in 0..256 {
            perm.swap(i, i + (r.next() as usize & 0x7fff_ffff) % (256 - i));
        }
        Self { origin, perm }
    }
    fn sample(&self, x: f64, y: f64, z: f64, smear: f64) -> f64 {
        let coord = |v: f64, i: usize| {
            let n = v + self.origin[i];
            (n.floor() as i64 as usize & 255, n - n.floor())
        };
        let (ix, x) = coord(x, 0);
        let (iy, dy) = coord(y, 1);
        let (iz, z) = coord(z, 2);
        let v = fade(dy);
        let dy = if smear > 0. {
            let limit = if y >= 0. { dy.min(y) } else { dy };
            dy - (limit / smear + 1e-7).floor() * smear
        } else {
            dy
        };
        let p = |i: usize| self.perm[i & 255] as usize;
        let pair = |i: usize, j: usize| {
            let h = p(p(ix + i) + iy + j) + iz;
            let g = |k: usize| grad(p(h + k) & 15, x - i as f64, dy - j as f64, z - k as f64);
            lerp(g(0), g(1), fade(z))
        };
        let row = |i| lerp(pair(i, 0), pair(i, 1), v);
        lerp(row(0), row(1), fade(x))
    }
}
pub(super) struct Normal {
    octaves: [Vec<(Perlin, f64, f64)>; 2],
    scale: f64,
}
impl Normal {
    pub fn new(root: &mut Random, n: usize, amps: &[f64]) -> Self {
        Self::seeded(root.next(), n, amps)
    }
    pub fn seeded(seed: u64, n: usize, amps: &[f64]) -> Self {
        let mut r = Random::new(seed);
        let size = (1 << amps.len()) as f64;
        let octaves = std::array::from_fn(|_| {
            let mut out = Vec::new();
            for i in (0..=n).rev() {
                let amp = amps.get(i).copied().unwrap_or(0.);
                if amp != 0. {
                    out.push((
                        Perlin::new(&mut r),
                        1. / (1u32 << (n - i)) as f64,
                        amp * size / (size - 1.) / (2 << i) as f64,
                    ));
                } else if i == n {
                    Perlin::new(&mut r);
                } else {
                    r.skip();
                }
            }
            out.reverse();
            out
        });
        let len = amps.iter().rposition(|a| *a != 0.).unwrap() + 1
            - amps.iter().position(|a| *a != 0.).unwrap();
        Self {
            octaves,
            scale: (1. / 6.) / (0.1 * (1. + 1. / len as f64)),
        }
    }
    pub fn sample(&self, x: f64, y: f64, z: f64) -> f64 {
        let wrap = |v: f64| v - (v / 33554432. + 0.5).floor() * 33554432.;
        let sum = |i: usize, k: f64| {
            self.octaves[i]
                .iter()
                .map(|(p, f, a)| {
                    p.sample(wrap(x * k * f), wrap(y * k * f), wrap(z * k * f), 0.) * a
                })
                .sum::<f64>()
        };
        ((sum(0, 1.) + sum(1, 1.0181268882175227)) * self.scale) as f32 as f64
    }
}
pub(super) struct Base([Vec<Perlin>; 3]);
impl Base {
    pub fn new(seed: u64) -> Self {
        let mut root = Random::new(seed);
        Self(std::array::from_fn(|i| {
            let mut r = Random::new(root.next());
            (0..if i == 2 { 8 } else { 16 })
                .map(|_| Perlin::new(&mut r))
                .collect()
        }))
    }
    pub fn sample(&self, x: f64, y: f64, z: f64) -> f64 {
        let sum = |i: usize, k: f64, h: f64| {
            let mut f = 684.412;
            let mut value = 0.;
            for p in &self.0[i] {
                value += p.sample(x * k * f, y * h * f, z * k * f, f) * (684.412 / f);
                f *= 0.5;
            }
            value
        };
        let t = sum(2, 0.25 / 80., 0.125 / 160.) / 20. + 0.5;
        let limit = |i| sum(i, 0.25, 0.125);
        (if t <= 0. {
            limit(0)
        } else if t >= 1. {
            limit(1)
        } else {
            lerp(limit(0), limit(1), t)
        }) / 65536.
    }
}

#[test]
fn pnx_normal_noise_samples() {
    // Independent samples from Java NormalNoise at PowerNukkitX 9ac06e126,
    // including skipped octaves in the temperature sampler.
    let mut rng = Random::new((-879462i64) as u64);
    let continents = Normal::new(&mut rng, 9, &[1., 1., 2., 2., 2., 1., 1., 1., 1.]);
    let temperature = Normal::new(&mut rng, 10, &[1.5, 0., 1., 0., 0., 0.]);
    assert_eq!(continents.sample(-265.25, 0., 718.5) as f32, 0.17780654);
    assert_eq!(temperature.sample(-265.25, 0., 718.5) as f32, -5.5503304e-4);
}
