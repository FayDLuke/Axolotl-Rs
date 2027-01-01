//! Bedrock 1.26.70.3 component groups, in server ticks. See POWERNUKKITX.md.
use super::{roll, Animal, Game, Species};
use crate::bedrock::{states, Terrain};
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Traits {
    pub gear: super::equipment::Gear,
    pub climate: u8,
    pub voice: u8,
    pub juvenile: bool,
    pub paused: bool,
    pub ignited: bool,
    pub conversion: u16,
    pub natural: bool,
    pub shell: bool,
    pub rod: bool,
}

impl Species {
    pub(super) fn spider(self) -> bool {
        matches!(self, Self::Spider | Self::CaveSpider)
    }

    pub(super) fn zombie(self) -> bool {
        matches!(self, Self::Zombie | Self::Husk | Self::Drowned)
    }

    pub(super) fn voices(self) -> u8 {
        match self {
            Self::Pig => 3,
            Self::Cow | Self::Chicken => 2,
            _ => 1,
        }
    }

    pub(super) fn movement(self) -> f32 {
        match self {
            Self::Spider | Self::CaveSpider => 0.30,
            Self::Zombie | Self::Husk | Self::Drowned => 0.23,
            Self::Creeper => 0.20,
            _ => 0.25,
        }
    }
}

impl Traits {
    pub(super) fn new(species: Species) -> Self {
        Self {
            voice: roll(species.voices().into()) as u8,
            ..Self::default()
        }
    }

    pub(super) fn valid(self, kind: Species, growth: u16) -> bool {
        self.gear.valid(kind)
            && self.climate <= 2
            && (self.climate == 0 || kind.voices() > 1)
            && self.voice < kind.voices()
            && (!self.juvenile || kind.zombie())
            && (!self.paused || growth > 0)
            && (growth == 0 || !kind.hostile())
            && (!self.ignited || kind == Species::Creeper)
            && (!(self.shell || self.rod) || kind.zombie())
            && self.conversion
                < match kind {
                    Species::Zombie | Species::Husk => 900,
                    Species::Drowned => 440,
                    Species::Skeleton => 400,
                    _ => 1,
                }
    }
}

pub(super) fn climate(biome: i32) -> u8 {
    match biome {
        2 | 17 | 21..=23 | 35..=39 | 48 | 49 | 130 | 149 | 151 | 163..=167 => 1,
        10..=13 | 26 | 30..=33 | 46 | 47 | 140 | 158 | 160 | 161 | 182..=185 => 2,
        _ => 0,
    }
}

pub(super) fn wool(zone: u8, draw: u32) -> u8 {
    let colors = match zone {
        1 => [12, 7, 8, 0, 15, 6],
        2 => [15, 8, 7, 0, 12, 6],
        _ => [0, 15, 8, 7, 12, 6],
    };
    colors[[81836, 86836, 91836, 96836, 99836].partition_point(|&n| draw >= n)]
}

pub(super) fn powder(id: i32) -> bool {
    states::name(id) == Some("powder_snow")
}

impl Animal {
    pub(super) fn movement(&self) -> f32 {
        if self.traits.juvenile {
            0.35
        } else {
            self.species.movement()
        }
    }

    pub(super) fn radius(&self) -> f32 {
        if self.traits.juvenile {
            0.245
        } else {
            self.species.radius() * self.scale()
        }
    }

    pub(super) fn adapt(&mut self, terrain: &Terrain, natural: bool) {
        let zone = climate(terrain.biome_at(self.block()));
        if self.species.voices() > 1 {
            self.traits.climate = zone;
        }
        if self.species == Species::Sheep {
            self.color = wool(zone, roll(100000));
        }
        self.traits.natural = natural;
        if self.species == Species::Drowned {
            self.traits.shell = roll(100) < 8;
            self.traits.rod = !self.trident && roll(10000) < 375;
        }
        if natural {
            self.traits
                .gear
                .roll(self.species, terrain.environment.lock().unwrap().difficulty);
        }
        if natural && roll(20) == 0 {
            if self.species.zombie() {
                self.traits.juvenile = true;
            } else if !self.species.hostile() {
                self.life.growth = super::life::GROW;
            }
        }
    }

    pub(super) fn egg(&self) -> &'static str {
        match self.traits.climate {
            1 => "brown_egg",
            2 => "blue_egg",
            _ => "egg",
        }
    }

    pub(super) fn weapon(&self) -> Option<&'static str> {
        if self.trident {
            Some("trident")
        } else if self.traits.rod {
            Some("fishing_rod")
        } else if self.species.archer() {
            Some("bow")
        } else {
            self.traits.gear.weapon()
        }
    }

    pub(super) fn monster_xp(&self) -> i32 {
        let base = if self.traits.juvenile { 12 } else { 5 };
        let count = u32::from(self.weapon().is_some())
            + u32::from(self.traits.shell)
            + self.traits.gear.mask().count_ones();
        base + (0..count).map(|_| 1 + roll(3) as i32).sum::<i32>()
    }

    // The sensor can cancel the initial timer. Once transformation starts
    // the final 15 seconds continue even if the mob leaves the fluid.
    pub(super) fn environment(&mut self, game: &Game) {
        let id = game.terrain.get(self.block());
        let snow = powder(id);
        let wet = self.motion.contact.submerged;
        let (sensor, delay, target, sound) = match self.species {
            Species::Zombie => (wet, 600, Species::Drowned, "convert_to_drowned"),
            Species::Husk => (wet, 600, Species::Zombie, "mob.husk.convert_to_zombie"),
            Species::Drowned => (snow, 140, Species::Zombie, "convert_to_zombie"),
            Species::Skeleton => (snow, 400, Species::Stray, "convert_to_stray"),
            _ => return,
        };
        let t = &mut self.traits.conversion;
        if !sensor && *t < delay {
            *t = 0;
            return;
        }
        *t += 1;
        if *t
            < delay
                + if self.species == Species::Skeleton {
                    0
                } else {
                    300
                }
        {
            return;
        }
        *t = 0;
        self.species = target;
        self.motion.route.reset();
        self.motion.attack_delay = 0;
        // Conversions preserve the existing gear and age group.
        game.emit(self.position, super::Kind::Play(sound), -1);
    }
}
