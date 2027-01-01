//! Living damage, absorption and HungerManager. Only the server advances these timers.
use super::{GameMode, Slot};
use std::sync::Arc;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Cause {
    Melee,
    Projectile,
    Lava,
    Explosion,
    Fall,
    FireTick,
    Void,
    Magic,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Vitals {
    pub health: f32,
    pub fire_ticks: i16,
    pub absorption: f32,
    pub food_level: i32,
    pub food_saturation_level: f32,
    pub food_exhaustion_level: f32,
    pub food_tick_timer: i32,
    pub max_health: f32,
    pub speed: f32,
}
impl Default for Vitals {
    fn default() -> Self {
        Self {
            health: 20.,
            fire_ticks: 0,
            absorption: 0.,
            food_level: 20,
            food_saturation_level: 20.,
            food_exhaustion_level: 0.,
            food_tick_timer: 0,
            max_health: 20.,
            speed: 0.1,
        }
    }
}
impl Vitals {
    pub fn valid(self) -> bool {
        (0.0..=1044.).contains(&self.health)
            && self.fire_ticks >= 0
            && (0.0..=1024.).contains(&self.absorption)
            && (0..=20).contains(&self.food_level)
            && (0.0..=20.).contains(&self.food_saturation_level)
            && (0.0..=5.).contains(&self.food_exhaustion_level)
            && (0..80).contains(&self.food_tick_timer)
    }
    pub fn changed(self, mut previous: Self) -> bool {
        previous.food_tick_timer = self.food_tick_timer;
        previous.fire_ticks = self.fire_ticks; // ONFIRE is metadata, not an attribute
        self != previous
    }
    pub fn heal(&mut self, points: f32) {
        if self.health > 0.0 {
            self.health = (self.health + points).min(self.max_health);
        }
    }
    fn set_food(&mut self, n: i32) {
        if [17, 6, 0].iter().any(|&v| (self.food_level > v) != (n > v)) {
            self.food_tick_timer = 0;
        }
        self.food_level = n.clamp(0, 20);
    }
    pub fn feed(&mut self, food: i32, saturation: f32) {
        self.set_food(self.food_level + food);
        self.food_saturation_level = (self.food_saturation_level + saturation).min(20.);
    }
    pub fn exhaust(&mut self, points: f32) {
        self.food_exhaustion_level += points;
        while self.food_exhaustion_level >= 4.0 {
            self.food_exhaustion_level -= 4.;
            if self.food_saturation_level > 0. {
                self.food_saturation_level = (self.food_saturation_level - 1.).max(0.);
            } else if self.food_level > 0 {
                self.set_food(self.food_level - 1);
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Damage {
    pub reason: super::death::Reason,
    pub protection: u8,
    pub(super) cooldown: u8,
    pub(super) last: f32,
    pub hits: u64,
    pub totems: u64,
}

impl Slot {
    pub fn finite(&self) -> bool {
        matches!(self.mode, GameMode::Survival | GameMode::Adventure)
    }
    pub(super) fn ignite(&mut self, seconds: i16) {
        // Living::setOnFire truncates the reduction to whole seconds.
        let protection = i32::from(self.inventory.fire_protection());
        let seconds = i32::from(seconds);
        let ticks = (seconds - seconds * protection * 15 / 100) * 20;
        self.vitals.fire_ticks = self
            .vitals
            .fire_ticks
            .max(ticks.min(i32::from(i16::MAX)) as i16);
    }
    fn tick_fire(&mut self) {
        if self.vitals.fire_ticks <= 0 {
            return;
        }
        if !self.finite() {
            self.vitals.fire_ticks = 0;
            return;
        }
        self.vitals.fire_ticks -= 1;
        if self.vitals.fire_ticks % 20 == 0 && self.effects.level(12) == 0. {
            self.hurt(1., Cause::FireTick);
        }
    }
    pub fn hurt(&mut self, amount: f32, cause: Cause) -> bool {
        if !self.finite() || self.dead || self.damage.protection != 0 || self.vitals.health <= 0. {
            return false;
        }
        let previous = if self.damage.cooldown == 0 {
            0.
        } else {
            self.damage.last
        };
        if previous >= amount {
            return false;
        }
        let reduction = if cause == Cause::Void {
            0.
        } else {
            (0.2 * self.effects.level(11)).min(1.)
        };
        let defense = if matches!(
            cause,
            Cause::Melee | Cause::Projectile | Cause::Lava | Cause::Explosion
        ) {
            self.inventory.defense()
        } else {
            0
        };
        let protection = self.inventory.protection(cause);
        let damage = (amount - previous)
            * (1. - 0.04 * f32::from(defense))
            * (1. - reduction)
            * (1. - protection);
        if damage <= 0. {
            return false;
        }
        if self.damage.cooldown == 0 {
            self.damage.cooldown = 10;
        }
        self.damage.last = amount;
        self.damage.hits = self.damage.hits.wrapping_add(1);
        let absorbed = damage.min(self.vitals.absorption);
        self.vitals.absorption -= absorbed;
        self.vitals.health = (self.vitals.health - (damage - absorbed)).max(0.);
        if self.vitals.health <= 0.
            && cause != Cause::Void
            && Arc::make_mut(&mut self.inventory).consume_totem()
        {
            self.vitals.health = 1.;
            self.inventory_dirty = true;
            self.damage.totems = self.damage.totems.wrapping_add(1);
            self.totem_effects();
        }
        // Living::applyPostDamageEffects only runs if the victim survived.
        if self.vitals.health <= 0. {
            self.damage.reason = super::death::Reason::lethal(cause, damage - absorbed);
        } else if defense > 0 {
            Arc::make_mut(&mut self.inventory).wear_armor(amount);
            self.inventory_dirty = true;
        }
        self.vitals.exhaust(0.1);
        true
    }
    pub fn tick_vitals(&mut self, difficulty: u8) {
        if !self.active || self.dead {
            return;
        }
        self.damage.protection = self.damage.protection.saturating_sub(1);
        self.damage.cooldown = self.damage.cooldown.saturating_sub(1);
        self.tick_movement();
        self.tick_food();
        self.tick_fire();
        if self.vitals.health <= 0. {
            return;
        }
        self.tick_effects();
        if !self.finite() || self.vitals.health <= 0. {
            return;
        }
        if self.pose.position[1] - super::world::EYE_HEIGHT <= -80. {
            self.hurt(10., Cause::Void);
        }
        let v = &mut self.vitals;
        v.food_tick_timer = (v.food_tick_timer + 1) % 80;
        if difficulty == 0 && v.food_tick_timer % 10 == 0 {
            if v.food_level < 20 {
                v.feed(1, 0.);
            }
            if v.food_tick_timer % 20 == 0 {
                v.heal(1.);
            }
        }
        if v.food_tick_timer == 0 {
            if v.food_level >= 18 && v.health < v.max_health {
                v.heal(1.);
                v.exhaust(6.);
            } else if v.food_level == 0
                && match difficulty {
                    1 => v.health > 10.,
                    2 => v.health > 1.,
                    3 => true,
                    _ => false,
                }
            {
                self.hurt(1., Cause::Other);
            }
        }
    }
}
