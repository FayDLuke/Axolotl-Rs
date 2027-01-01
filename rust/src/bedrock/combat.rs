//! Server-authoritative target selection and melee combat.
use super::{
    vitals::Cause, wire::Packet, world::EYE_HEIGHT, world_event::Kind, Game, GameMode, Pose,
    Session, Slot, Terrain,
};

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
    animation(actor, 1, 0.)
}
pub(super) fn animation(actor: u32, action: u8, data: f32) -> Packet {
    let mut p = Packet::new(0x2c);
    p.raw(&[action]);
    p.uint(actor);
    p.float(data);
    p.raw(&[0; 2]);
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
        if actor == self.actor || self.edits >= 32 || self.awaiting_move {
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
        let critical = !attacker.movement.sprinting
            && attacker.fall_distance > 0.
            && attacker.effects.level(15) == 0.;
        if critical {
            amount *= 1.5;
        }
        if self.actors.contains(actor) {
            self.game
                .boat_action(actor, players.get_mut(&attacker_id).unwrap(), true);
            return;
        }
        if self.animals.contains(actor) {
            let attacker = players.get_mut(&attacker_id).unwrap();
            self.animal_action(actor, attacker, Some(amount));
            return;
        }
        if !self.game.settings.pvp {
            return;
        }
        let Some(target_id) = players
            .values()
            .find(|s| s.actor == actor && s.active && !s.dead)
            .map(|s| s.player.uuid)
        else {
            return;
        };
        let [Some(attacker), Some(target)] = players.get_disjoint_mut([&attacker_id, &target_id])
        else {
            return;
        };
        if !self.view.contains(target.pose.block()) || !attacker.eye_pose().can_attack(target.pose)
        {
            return;
        }
        let victim = target.pose;
        let mut middle = victim.position;
        middle[1] += target.movement.height() * 0.5 - EYE_HEIGHT;
        let equipped = target.inventory.armor_count();
        let hit = target.hurt(amount, Cause::Melee);
        let sound = if hit {
            "attack.strong"
        } else {
            "attack.nodamage"
        };
        self.game.emit(middle, Kind::PlayerSound(sound), -1);
        attacker.swings = attacker.swings.wrapping_add(1);
        if hit {
            if critical {
                self.game.emit(middle, Kind::Animation(actor, 4), 55);
            }
            if sharpness != 0 {
                self.game.emit(middle, Kind::Animation(actor, 5), 15);
            }
            if target.vitals.health <= 0. {
                target.damage.reason = super::death::Reason::Player(attacker.player.name.clone());
                if self.game.die(target).is_err() {
                    target.vitals.health = 1.;
                }
            } else {
                self.game.armor_breaks(target, equipped);
                target.push_from(from, weapon.level("knockback"));
                self.game.reflect_thorns(target, attacker, |limit| {
                    getrandom::u32().unwrap_or(u32::MAX) % limit
                });
                let fire = weapon.level("fire_aspect");
                if fire > 0 && !target.dead {
                    target.ignite(4 * i16::from(fire));
                }
            }
        }
        if hit && !attacker.dead && attacker.finite() {
            attacker.vitals.exhaust(0.1);
            attacker.wear_tool(self.game, true);
        }
    }
}

impl Game {
    // Check before death drops clear inventory. Normal wear and Thorns can
    // each remove pieces and Living::damageItem plays one sound per piece.
    fn armor_breaks(&self, wearer: &Slot, before: usize) {
        for _ in wearer.inventory.armor_count()..before {
            self.emit(wearer.pose.feet(), Kind::Sound("break"), -1);
        }
    }

    fn reflect_thorns<'a>(
        &self,
        mut wearer: &'a mut Slot,
        mut other: &'a mut Slot,
        mut roll: impl FnMut(u32) -> u32,
    ) {
        // Thorns is magic damage from another entity. If both players have
        // Thorns, the damage cooldown only accepts strictly stronger hits.
        // Iterate instead of recursively re-entering the player map.
        while wearer.inventory.has_thorns() {
            let equipped = wearer.inventory.armor_count();
            let amount = std::sync::Arc::make_mut(&mut wearer.inventory).thorns(&mut roll);
            self.armor_breaks(wearer, equipped);
            wearer.inventory_dirty = true;
            let amount = f32::from(amount) * (1. + 0.3 * wearer.effects.level(5));
            if amount == 0. || !other.hurt(amount, Cause::Magic) {
                break;
            }
            if other.vitals.health <= 0. {
                if self.die(other).is_err() {
                    other.vitals.health = 1.;
                }
                break;
            }
            other.push_from(wearer.pose, 0);
            std::mem::swap(&mut wearer, &mut other);
        }
    }
}

impl Slot {
    pub(super) fn push_from(&self, from: Pose, level: u8) {
        if let Some(packet) = knockback(self.actor, from, self.pose, level) {
            let _ = self.inbox.lock().unwrap().deliver(packet, false);
        }
    }

    pub(super) fn move_to(&mut self, pose: Pose, terrain: &Terrain) {
        let descent = self.pose.position[1] - pose.position[1];
        self.pose = pose;
        let feet = pose.feet();
        let cell = feet.map(|n| n.floor() as i32);
        let id = terrain.get(cell);
        if !self.finite()
            || descent < 0.0
            || (super::fluids::liquid(id).is_some()
                && feet[1] < super::fluids::surface(cell[1], id))
        {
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
    fn thorns_and_fire_protection_apply_to_equipped_pieces() -> anyhow::Result<()> {
        use crate::{
            bedrock::{inventory::Change, Player},
            config::Settings,
        };
        use std::sync::Arc;
        let game = Game::new(&Settings::parse("gamemode=survival").unwrap())?;
        let ids = [uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)];
        for (id, name) in ids.into_iter().zip(["Alice", "Bob"]) {
            let player = Arc::new(Player {
                name: name.into(),
                uuid: id,
                skin: vec![],
                xuid: String::new(),
            });
            game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
            let mut players = game.players.lock().unwrap();
            let slot = players.get_mut(&id).unwrap();
            slot.active = true;
            let inv = Arc::make_mut(&mut slot.inventory);
            for (cmd, args) in [
                ("give", "iron_chestplate"),
                ("enchant", "thorns 3"),
                ("enchant", "fire_protection 4"),
            ] {
                inv.apply_command(Change::parse(cmd, args).unwrap())
                    .unwrap();
            }
            assert!(inv.equip_held(0, inv.hand().stack.item.id));
        }
        let mut players = game.players.lock().unwrap();
        let [Some(a), Some(b)] = players.get_disjoint_mut([&ids[0], &ids[1]]) else {
            unreachable!()
        };
        a.ignite(8);
        a.ignite(4);
        assert_eq!(a.vitals.fire_ticks, 80);
        for _ in 0..20 {
            a.tick_vitals(2);
        }
        assert!((19.19..19.37).contains(&a.vitals.health));
        assert!(!a.inventory_dirty);
        a.mode = GameMode::Creative;
        a.tick_vitals(2);
        assert_eq!(a.vitals.fire_ticks, 0);
        a.mode = GameMode::Survival;
        a.damage.cooldown = 0;
        a.vitals.health = 20.;
        // Both sides trigger. Equal damage on the next bounce must stop.
        let mut rolls = 0;
        game.reflect_thorns(a, b, |limit| {
            rolls += 1;
            assert!(rolls <= 6);
            if limit == 100 {
                44
            } else {
                3
            }
        });
        assert_eq!(rolls, 6);
        assert_eq!((a.vitals.health, b.vitals.health), (16., 16.));
        assert!(a.inventory_dirty && b.inventory_dirty);
        a.damage.cooldown = 0;
        a.vitals.health = 1.;
        game.reflect_thorns(b, a, |_| 0);
        assert!(a.dead);
        assert!(matches!(
            a.damage.reason,
            crate::bedrock::death::Reason::Magic
        ));
        assert_eq!(game.drops.count(), 1);

        // Two successful procs cost six of the 241 durability. Even a
        // failed roll spends the final point and must emit exactly once.
        let events = game.world_events.subscribe();
        Arc::make_mut(&mut b.inventory).wear_armor(234. * 4.);
        assert_eq!(b.inventory.armor_count(), 1);
        game.reflect_thorns(b, a, |_| 99);
        assert_eq!(b.inventory.armor_count(), 0);
        assert_eq!(events.len(), 1);
        game.reflect_thorns(b, a, |_| 99);
        assert_eq!(events.len(), 1);
        Ok(())
    }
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
