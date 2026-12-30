//! ExperienceManager, ExperienceUtils and XpCommand.
use super::{
    commands::{argument, by_prefix},
    world::EYE_HEIGHT,
    world_event::Kind,
    Game, Slot,
};

pub(super) const MAX_LEVEL: i32 = 24791;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub(super) struct Experience {
    pub level: i32,
    pub progress: f32,
    pub lifetime: i32,
}

impl Experience {
    pub fn valid(&self) -> bool {
        (0..=MAX_LEVEL).contains(&self.level)
            && (0.0..=1.0).contains(&self.progress)
            && self.lifetime >= 0
    }
    fn current(self) -> i64 {
        let n = i64::from(self.level);
        let (base, cost) = match n {
            0..=15 => (n * n + 6 * n, 2 * n + 7),
            16..=30 => ((5 * n * n - 81 * n) / 2 + 360, 5 * n - 38),
            _ => ((9 * n * n - 325 * n) / 2 + 2220, 9 * n - 158),
        };
        base + (cost as f64 * f64::from(self.progress)) as i64
    }
    pub fn add(&mut self, amount: i32) -> i32 {
        // Axolotl-PM uses the positive root of the piecewise quadratic,
        // including its fractional part, for the progress attribute.
        let amount = amount.clamp(0, i32::MAX - self.lifetime);
        let total = self.current() + i64::from(amount);
        let (a, b, c): (f64, f64, f64) = match total {
            0..=352 => (1., 6., 0.),
            353..=1507 => (2.5, -40.5, 360.),
            _ => (4.5, -162.5, 2220.),
        };
        let level = ((-b + (b * b + 4. * a * (total as f64 - c)).sqrt()) / (2. * a))
            .min(f64::from(MAX_LEVEL));
        self.level = level as i32;
        self.progress = level.fract() as f32;
        self.lifetime += amount;
        amount
    }
    pub fn death_orbs(self) -> Vec<i32> {
        let mut points = (self.level * 7).min(100);
        let mut orbs = Vec::new();
        for size in [73, 37, 17, 7, 3, 1] {
            while points >= size {
                points -= size;
                orbs.push(size);
            }
        }
        orbs
    }
}

impl Slot {
    pub(super) fn pickup_xp(&mut self, game: &Game, value: i32) {
        self.xp_cooldown = 2;
        let before = self.inventory.hand();
        let remaining = std::sync::Arc::make_mut(&mut self.inventory).mend(value);
        if remaining != value {
            self.inventory_dirty = true;
            self.refresh_mining_hand(before);
        }
        if remaining == 0 {
            return;
        }
        let old = self.xp;
        self.xp.add(remaining);
        let mut pos = self.pose.position;
        pos[1] -= EYE_HEIGHT;
        if self.xp.level / 5 > old.level / 5 {
            let volume = 0x1000_0000 * (self.xp.level.min(30) / 5);
            game.emit(pos, Kind::Sound("levelup"), volume);
        } else if self.xp.current() > old.current() {
            game.emit(pos, Kind::Level(1051), 0);
        }
    }
}

impl Game {
    pub(super) fn xp(&self, sender: Option<&str>, args: &str) -> Result<String, &'static str> {
        let (amount, rest) = argument(args).ok_or("Usage: /xp <amount>[L] [player]")?;
        let name = match argument(rest) {
            None if rest.is_empty() => sender,
            Some(("@s", "")) => sender,
            Some((name, "")) => Some(name),
            _ => None,
        }
        .ok_or("Specify a player")?;
        let levels = amount.strip_suffix('L');
        let delta = levels
            .unwrap_or(amount)
            .parse::<i32>()
            .map_err(|_| "Invalid XP amount")?;
        let mut players = self.players.lock().unwrap();
        let id = by_prefix(players.values(), name)
            .ok_or("Player not found")?
            .player
            .uuid;
        let slot = players.get_mut(&id).unwrap();
        if slot.dead {
            return Err("Player is dead");
        }
        let xp = &mut slot.xp;
        let (change, unit) = if levels.is_some() {
            let change = delta.clamp(-xp.level, MAX_LEVEL - xp.level);
            xp.level += change;
            (change, "levels")
        } else {
            if delta < 0 {
                return Err("Cannot withdraw XP points");
            }
            (xp.add(delta), "points")
        };
        Ok(format!("{}: {change:+} XP {unit}", slot.player.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn level_boundaries_and_lifetime() {
        for (points, level) in [
            (0, 0),
            (7, 1),
            (315, 15),
            (352, 16),
            (394, 17),
            (1395, 30),
            (1507, 31),
            (1628, 32),
        ] {
            let mut xp = Experience::default();
            xp.add(points);
            assert_eq!(
                (xp.level, xp.progress, xp.current()),
                (level, 0., i64::from(points))
            );
            assert_eq!(xp.lifetime, points);
        }
        let mut xp = Experience::default();
        xp.add(i32::MAX);
        assert!(xp.valid());
        assert_eq!(xp.add(1), 0);
        assert_eq!(xp.lifetime, i32::MAX);
        assert_eq!(xp.death_orbs(), [73, 17, 7, 3]);
    }
}
