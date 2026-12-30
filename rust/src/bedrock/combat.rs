//! Server-authoritative target selection and melee combat.
use super::{wire::Packet, world::EYE_HEIGHT, GameMode, Pose, Session, Slot, Terrain};

impl Pose {
    fn can_attack(self, target: Pose) -> bool {
        let [x, y, z] = self.position;
        let [a, b, c] = target.position;
        let (dx, dy, dz) = (a - x, b - y - EYE_HEIGHT, c - z);
        let [pitch, yaw, _] = self.rotation.map(f32::to_radians);
        let dot = pitch.cos() * (dz * yaw.cos() - dx * yaw.sin()) - dy * pitch.sin();
        dx * dx + dy * dy + dz * dz <= 64. && dot >= -0.8660254
    }
}

pub(super) fn swing(actor: u32) -> Packet {
    let mut p = Packet::new(0x2c);
    p.raw(&[1]);
    p.uint(actor);
    p.raw(&[0; 6]);
    p
}
fn knockback(actor: u32, from: Pose, to: Pose, level: u8) -> Option<Packet> {
    let [x, _, z] = from.position;
    let dx = to.position[0] - x;
    let dz = to.position[2] - z;
    let length = dx.hypot(dz);
    if length < 0.0001 {
        return None;
    }
    let mut p = Packet::new(0x28);
    p.uint(actor);
    // Living::knockBack halves existing motion on the second impulse.
    let force = if level == 0 {
        0.4
    } else {
        0.2 + 0.5 * f32::from(level)
    };
    p.float(force * dx / length);
    p.float(0.4);
    p.float(force * dz / length);
    p.uint(0);
    Some(p)
}

impl Session<'_> {
    pub(super) fn attack(&mut self, actor: u32, selected: i32, item: i16) {
        if !self.game.settings.pvp || actor == self.actor || self.edits >= 32 || self.awaiting_move
        {
            return;
        }
        self.edits += 1;
        let mut players = self.game.players.lock().unwrap();
        let attacker_id = self.player.as_ref().unwrap().uuid;
        let attacker = &players[&attacker_id];
        let held = attacker.inventory.hand();
        if attacker.dead
            || attacker.mode == GameMode::Spectator
            || attacker.teleport_id != self.sent_teleport
            || i32::from(held.slot) != selected
            || held.stack.item.id != item
        {
            return;
        }
        let from = attacker.pose;
        let weapon = held.stack.item;
        let mut amount = weapon.attack_points()
            * (1. + 0.3 * attacker.effects.level(5) - 0.2 * attacker.effects.level(18));
        let sharpness = weapon.level("sharpness");
        if sharpness != 0 {
            amount += 0.5 * f32::from(sharpness + 1);
        }
        if attacker.fall_distance > 0. && attacker.effects.level(15) == 0. {
            amount *= 1.5;
        }
        let Some(target) = players
            .values_mut()
            .find(|s| s.actor == actor && s.active && !s.dead)
        else {
            return;
        };
        if !self.view.contains(target.pose.block()) || !from.can_attack(target.pose) {
            return;
        }
        let hit = target.hurt(amount, super::vitals::Cause::Melee);
        if hit {
            if target.vitals.health <= 0. {
                if self.game.die(target).is_err() {
                    target.vitals.health = 1.;
                }
            } else if let Some(packet) =
                knockback(actor, from, target.pose, weapon.level("knockback"))
            {
                let _ = target.inbox.lock().unwrap().deliver(packet, false);
            }
        }
        let attacker = players.get_mut(&attacker_id).unwrap();
        attacker.swings = attacker.swings.wrapping_add(1);
        if hit && attacker.finite() {
            attacker.vitals.exhaust(0.1);
            attacker.wear_tool(true);
        }
    }
}

impl Slot {
    pub(super) fn move_to(&mut self, pose: Pose, terrain: &Terrain) {
        let descent = self.pose.position[1] - pose.position[1];
        self.pose = pose;
        if !self.finite() || descent < 0.0 {
            self.fall_distance = 0.;
            return;
        }
        self.fall_distance += descent;
        if super::mining::on_ground(pose, terrain) {
            let damage = (self.fall_distance - 3. - self.effects.level(8) - 0.0001).ceil();
            self.fall_distance = 0.;
            if damage > 0. {
                self.hurt(damage, super::vitals::Cause::Fall);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reach_checks_distance_and_facing() {
        let a = Pose::default();
        let mut b = a;
        b.position[2] += 6.;
        assert!(a.can_attack(b) && !b.can_attack(a));
        b.position[2] += 3.;
        assert!(!a.can_attack(b));
        b.position[2] -= 9.;
        assert!(knockback(1, a, b, 0).is_none());
    }
}
