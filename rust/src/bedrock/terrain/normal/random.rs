//! PowerNukkitX BedrockRandom and NukkitRandom have different MT19937
//! initialization and bounded sampling. Placement uses the former, terrain
//! materials use the latter. See POWERNUKKITX.md.
use super::noise::mix;

pub(super) fn position(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let mut s = seed
        ^ (x as u64).wrapping_mul(341873128712)
        ^ (y as u64).wrapping_mul(132897987541)
        ^ (z as u64).wrapping_mul(42317861);
    s = (s ^ (s >> 33)).wrapping_mul(0xff51afd7ed558ccd);
    s = (s ^ (s >> 33)).wrapping_mul(0xc4ceb9fe1a85ec53);
    s ^ (s >> 33)
}
pub(super) struct Mt {
    state: [u32; 624],
    index: usize,
}
impl Mt {
    pub fn bedrock(seed: u32) -> Self {
        let mut state = [0; 624];
        state[0] = seed;
        for i in 1..624 {
            let a = state[i - 1];
            state[i] = (a ^ (a >> 30))
                .wrapping_mul(1812433253)
                .wrapping_add(i as u32);
        }
        Self { state, index: 624 }
    }
    pub fn nukkit(seed: u64) -> Self {
        let mut mt = Self::bedrock(19650218);
        let s = &mut mt.state;
        let step = 0x9e3779b97f4a7c15u64;
        let mut seed = if seed == step.wrapping_neg() {
            !seed
        } else {
            seed
        };
        let mut v = 0;
        for j in 0..624 {
            if j % 2 == 0 {
                seed = seed.wrapping_add(step);
                v = mix(seed);
            }
            let i = 1 + j % 623;
            if j == 623 {
                s[0] = s[623];
            }
            let a = s[i - 1];
            s[i] = (s[i] ^ (a ^ (a >> 30)).wrapping_mul(1664525))
                .wrapping_add(v as u32)
                .wrapping_add(j as u32);
            v >>= 32;
        }
        for i in (2..624).chain([1]) {
            if i == 1 {
                s[0] = s[623];
            }
            let a = s[i - 1];
            s[i] = (s[i] ^ (a ^ (a >> 30)).wrapping_mul(1566083941)).wrapping_sub(i as u32);
        }
        s[0] = 1 << 31;
        mt
    }
    pub fn next(&mut self) -> u32 {
        if self.index == 624 {
            let s = &mut self.state;
            for i in 0..624 {
                let b = (s[i] & 0x80000000) | (s[(i + 1) % 624] & 0x7fffffff);
                s[i] = s[(i + 397) % 624] ^ (b >> 1) ^ if b & 1 == 1 { 0x9908b0df } else { 0 };
            }
            self.index = 0;
        }
        let mut v = self.state[self.index];
        self.index += 1;
        v ^= v >> 11;
        v ^= (v << 7) & 0x9d2c5680;
        v ^= (v << 15) & 0xefc60000;
        v ^ (v >> 18)
    }
    pub fn float(&mut self) -> f32 {
        (self.next() >> 8) as f32 / 16777216.
    }
    // NukkitRandom.nextBoundedInt includes its upper endpoint.
    pub fn inclusive(&mut self, max: u32) -> u32 {
        let n = max + 1;
        loop {
            let value = u64::from(self.next()) * u64::from(n);
            if value as u32 >= n.wrapping_neg() % n {
                return (value >> 32) as u32;
            }
        }
    }
}

#[test]
fn nukkit_matches_java_long_seed_vectors() {
    // ReseedableMersenneTwister.next() from PNX 9ac06e126.
    for (seed, expected) in [
        (0, [-1253791045, -961816208, -1322844762]),
        (-879462, [-1997409771, 529685280, 1343132905]),
        (i64::MIN, [254169844, -1082431092, 683925304]),
        (i64::MAX, [-10005306, -629675810, -1239661272]),
    ] {
        let mut r = Mt::nukkit(seed as u64);
        assert_eq!(
            std::array::from_fn::<_, 3, _>(|_| r.next() as i32),
            expected
        );
    }
}
