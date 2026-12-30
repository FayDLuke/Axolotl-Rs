//! EffectCommand and Bedrock MobEffectPacket for the effects in StringToEffectParser.
use super::{
    commands::{argument, by_prefix},
    wire::Packet,
    Game, Slot,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const NAMES: &[&str] = &[
    "",
    "speed",
    "slowness",
    "haste",
    "mining_fatigue",
    "strength",
    "instant_health",
    "instant_damage",
    "jump_boost",
    "nausea",
    "regeneration",
    "resistance",
    "fire_resistance",
    "water_breathing",
    "invisibility",
    "blindness",
    "night_vision",
    "hunger",
    "weakness",
    "poison",
    "wither",
    "health_boost",
    "absorption",
    "saturation",
    "levitation",
    "fatal_poison",
    "conduit_power",
    "",
    "",
    "",
    "darkness",
];
const USAGE: &str =
    "Usage: /effect <player> <effect|clear> [seconds|infinite] [amplifier] [hideParticles]";

#[derive(Clone, Copy, Serialize, Deserialize, Debug)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct Effect {
    id: i8,
    amplifier: i8,
    duration: i32,
    show_particles: bool,
    ambient: bool,
    #[serde(skip)]
    elapsed: i32,
    #[serde(skip)]
    revision: u64,
}
impl Effect {
    fn amp(self) -> u8 {
        self.amplifier as u8
    }
    fn remaining(self) -> i32 {
        if self.duration < 0 {
            -1
        } else {
            self.duration - self.elapsed
        }
    }
    fn packet(self, actor: u32, event: u8) -> Packet {
        let mut p = Packet::new(0x1c);
        p.uint(actor);
        p.raw(&[event]);
        p.int(self.id.into());
        if event == 3 {
            p.raw(&[0; 5]);
        } else {
            p.int(i32::from(self.amp()));
            p.raw(&[self.show_particles as u8]);
            p.int(self.remaining());
            p.raw(&[0, self.ambient as u8]);
        }
        p
    }
}

#[derive(Default, Clone)]
pub(super) struct Effects {
    active: Arc<Vec<Effect>>,
    revision: u64,
}
impl Effects {
    fn get(&self, id: i8) -> Option<Effect> {
        self.active.iter().copied().find(|e| e.id == id)
    }
    pub fn level(&self, id: i8) -> f32 {
        self.get(id).map_or(0., |e| f32::from(e.amp()) + 1.)
    }
    pub fn invisible(&self) -> bool {
        self.get(14).is_some()
    }
    pub fn save(&self) -> Vec<Effect> {
        self.active
            .iter()
            .copied()
            .map(|e| Effect {
                duration: e.remaining(),
                elapsed: 0,
                ..e
            })
            .collect()
    }
    pub fn load(entries: Vec<Effect>) -> anyhow::Result<Self> {
        let mut result = Self::default();
        for entry in entries {
            anyhow::ensure!(
                NAMES.get(entry.id as usize).is_some_and(|s| !s.is_empty())
                    && (entry.duration > 0 || entry.duration == -1)
                    && result.get(entry.id).is_none(),
                "invalid saved effect"
            );
            result.replace(entry);
        }
        Ok(result)
    }
    fn replace(&mut self, mut effect: Effect) {
        self.revision = self.revision.wrapping_add(1);
        effect.revision = self.revision;
        let active = Arc::make_mut(&mut self.active);
        active.retain(|old| old.id != effect.id);
        active.push(effect);
    }
    pub fn sync(&mut self, next: &Self, actor: u32, out: &mut Vec<Packet>) {
        if self.revision == next.revision {
            return;
        }
        for old in self.active.iter() {
            if next.get(old.id).is_none() {
                out.push(old.packet(actor, 3));
            }
        }
        for effect in next.active.iter() {
            match self.get(effect.id) {
                Some(old) if old.revision == effect.revision => {}
                Some(_) => out.push(effect.packet(actor, 2)),
                None => out.push(effect.packet(actor, 1)),
            }
        }
        *self = next.clone();
    }
}
impl Slot {
    pub fn recalculate_effects(&mut self) {
        self.vitals.max_health = 20. + 4. * self.effects.level(21);
        self.vitals.health = self.vitals.health.min(self.vitals.max_health);
        self.vitals.speed =
            0.1 * (1. + 0.2 * self.effects.level(1)) * (1. - 0.15 * self.effects.level(2)).max(0.);
        if self.movement.sprinting {
            self.vitals.speed *= 1.3;
        }
        self.vitals.absorption = self.vitals.absorption.min(4. * self.effects.level(22));
    }
    pub fn clear_effects(&mut self, id: Option<i8>) {
        if self.effects.active.is_empty() {
            return;
        }
        Arc::make_mut(&mut self.effects.active).retain(|e| id.is_some_and(|i| i != e.id));
        self.effects.revision = self.effects.revision.wrapping_add(1);
        self.recalculate_effects();
    }
    pub fn food_effect(&mut self, id: i8, duration: i32, amplifier: u8) {
        self.apply_effect(id, duration, amplifier, true);
    }
    fn apply_effect(&mut self, id: i8, duration: i32, amplifier: u8, show_particles: bool) -> bool {
        if self.effects.get(id).is_some_and(|old| {
            old.amp() > amplifier
                || (old.amp() == amplifier
                    && duration != -1
                    && (old.duration < 0 || old.remaining() > duration))
        }) {
            return false;
        }
        self.effects.replace(Effect {
            id,
            duration,
            amplifier: amplifier as i8,
            show_particles,
            ambient: false,
            elapsed: 0,
            revision: 0,
        });
        if id == 22 {
            self.vitals.absorption = 4. * self.effects.level(22);
        }
        self.recalculate_effects();
        true
    }
    pub fn totem_effects(&mut self) {
        self.clear_effects(None);
        for (id, duration) in [(10, 800), (12, 800), (22, 100)] {
            self.apply_effect(id, duration, 1, true);
        }
    }
    pub fn tick_effects(&mut self) {
        if self.effects.active.is_empty() {
            return;
        }
        let revision = self.effects.revision;
        for i in 0..self.effects.active.len() {
            let e = self.effects.active[i];
            let amp = e.amp();
            let level = i32::from(amp) + 1;
            let ticks = if e.duration < 0 {
                i32::MAX - e.elapsed
            } else {
                e.remaining()
            };
            let due = |base: i32| ticks % (base >> amp.min(30)).max(1) == 0;
            match e.id {
                6 => self.vitals.heal((4 << amp.min(16)) as f32),
                7 => {
                    self.hurt((6 << amp.min(16)) as f32, super::vitals::Cause::Other);
                }
                10 if due(50) => self.vitals.heal(1.),
                17 if self.finite() => self.vitals.exhaust(0.1 * level as f32),
                19 | 25 if due(25) && (self.vitals.health > 1. || e.id == 25) => {
                    self.hurt(1., super::vitals::Cause::Other);
                }
                20 if due(40) => {
                    self.hurt(1., super::vitals::Cause::Other);
                }
                23 => self.vitals.feed(level, level as f32 * 2.),
                _ => {}
            }
            // Lethal damage can replace all effects via a totem.
            if self.effects.revision != revision {
                return;
            }
        }
        let active = Arc::make_mut(&mut self.effects.active);
        let len = active.len();
        active.retain_mut(|e| {
            e.elapsed += 1;
            if e.duration < 0 && e.elapsed == i32::MAX {
                e.elapsed = 0;
            }
            e.remaining() != 0
        });
        if active.len() != len {
            self.effects.revision = self.effects.revision.wrapping_add(1);
            self.recalculate_effects();
        }
    }
}
impl Game {
    pub(super) fn effect(&self, sender: Option<&str>, args: &str) -> Result<String, &'static str> {
        let (target, rest) = argument(args).ok_or(USAGE)?;
        let name = if target == "@s" {
            sender.ok_or(USAGE)?
        } else {
            target
        };
        let mut args = rest.split_whitespace();
        let effect = args.next().ok_or(USAGE)?.to_ascii_lowercase();
        let mut players = self.players.lock().unwrap();
        let uuid = by_prefix(players.values(), name)
            .ok_or("Player not found")?
            .player
            .uuid;
        let slot = players.get_mut(&uuid).unwrap();
        if slot.dead {
            return Err("Player is dead");
        }
        let target = slot.player.name.clone();
        if effect == "clear" {
            slot.clear_effects(None);
            return Ok(format!("Cleared effects for {target}"));
        }
        let id = NAMES
            .iter()
            .position(|&s| s == effect)
            .ok_or("Unknown effect")? as i8;
        let duration = match args.next() {
            None if matches!(id, 6 | 7 | 23) => 1,
            None => 600,
            Some(s) if s.eq_ignore_ascii_case("infinite") => -1,
            Some(s) => s
                .parse::<i32>()
                .ok()
                .filter(|&d| d >= 0)
                .and_then(|d| d.checked_mul(20))
                .ok_or("Invalid duration")?,
        };
        let amplifier = args
            .next()
            .unwrap_or("0")
            .parse::<u8>()
            .map_err(|_| "Invalid amplifier")?;
        let hidden = args
            .next()
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "true" | "on" | "1" | "t"));
        if args.next().is_some() {
            return Err(USAGE);
        }
        let prior = slot.effects.get(id);
        if duration == 0 {
            prior.ok_or("Effect not active")?;
            slot.clear_effects(Some(id));
            return Ok(format!("Removed {effect} from {target}"));
        }
        if !slot.apply_effect(id, duration, amplifier, !hidden) {
            return Err("A stronger or longer effect is already active");
        }
        Ok(format!("Applied {effect} to {target}"))
    }
}
