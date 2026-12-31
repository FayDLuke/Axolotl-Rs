//! Initial state sent by PreSpawnPacketHandler and NetworkSession.
use super::{wire::Packet, Experience};
use crate::config::GameMode;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Flags {
    riding: bool,
    boat_seat: Option<(u8, bool)>,
    invisible: bool,
    eating: bool,
    burning: bool,
    submerged: u16,
    sneaking: bool,
    sprinting: bool,
    swimming: bool,
    gliding: bool,
}

impl super::Slot {
    pub(super) fn flags(&self) -> Flags {
        Flags {
            riding: self.movement.vehicle.is_some(),
            boat_seat: self.movement.boat_seat,
            invisible: self.effects.invisible(),
            eating: self.eating.is_some(),
            burning: self.vitals.fire_ticks > 0,
            submerged: self.submerged_ticks.min(300).div_ceil(10) * 10,
            sneaking: self.movement.sneaking,
            sprinting: self.movement.sprinting,
            swimming: self.movement.swimming,
            gliding: self.movement.gliding,
        }
    }
}

// NetworkSession disables client prediction until the terrain is ready and
// the local player acknowledges spawn. FLAGS is replaced as a whole.
pub(super) fn metadata(
    actor: u32,
    waiting: bool,
    state: Flags,
    death: Option<super::Pos>,
) -> Packet {
    const CAN_SHOW_NAMETAG: u64 = 1 << 14;
    const NO_AI: u64 = 1 << 16;
    const CAN_CLIMB: u64 = 1 << 19;
    const BREATHING: u64 = 1 << 35;
    const HAS_COLLISION: u64 = 1 << 48;
    const AFFECTED_BY_GRAVITY: u64 = 1 << 49;
    let mut flags = CAN_SHOW_NAMETAG | CAN_CLIMB | BREATHING | HAS_COLLISION | AFFECTED_BY_GRAVITY;
    if state.submerged > 0 {
        flags &= !BREATHING;
    }
    if state.riding {
        flags |= 1 << 2;
    }
    if state.burning {
        flags |= 1;
    }
    if state.sneaking {
        flags |= 1 << 1;
    }
    if state.sprinting {
        flags |= 1 << 3;
    }
    if state.gliding {
        flags |= 1 << 32;
    }
    if state.swimming {
        flags |= 1 << 57;
    }
    if state.eating {
        flags |= 1 << 4;
    }
    if state.invisible {
        flags = (flags & !CAN_SHOW_NAMETAG) | (1 << 5);
    }
    if waiting {
        flags |= NO_AI;
    }
    let mut p = Packet::new(0x27);
    p.uint(actor);
    // Reset all three fields on initial sync even for profiles without
    // a death. Ordinary movement updates only need the FLAGS entry.
    let include_death = waiting || death.is_some();
    p.uint(
        1 + 2 * u32::from(state.submerged > 0)
            + 3 * u32::from(include_death)
            + u32::from(state.riding),
    );
    p.raw(&[0, 7, 7]); // FLAGS, LongMetadataProperty with matching inner type
    p.ulong(flags << 1); // signed VarLong, all flags here have positive values
    if state.submerged > 0 {
        for (key, air) in [(7, 300 - state.submerged), (42, 300)] {
            p.raw(&[key, 1, 1]);
            p.raw(&air.to_le_bytes());
        }
    }
    if state.riding {
        p.raw(&[56, 8, 8]);
        if let Some((seat, raft)) = state.boat_seat {
            p.float(-0.6 * f32::from(seat));
            p.float(1.22 + if raft { 0.1 } else { -0.2 });
        } else {
            p.float(0.);
            p.float(super::mobs::RIDER_OFFSET);
        }
        p.float(0.);
    }
    if include_death {
        p.uint(127); // PLAYER_DEATH_POSITION
        p.raw(&[6, 6]);
        for value in death.unwrap_or_default() {
            p.int(value);
        }
        p.uint(128); // PLAYER_DEATH_DIMENSION, Overworld
        p.raw(&[2, 2]);
        p.int(0);
        p.uint(129); // PLAYER_HAS_DIED
        p.raw(&[0, 0, u8::from(death.is_some())]);
    }
    p.raw(&[0; 3]); // empty property lists and zero tick
    p
}

pub(super) fn totem(actor: u32, pose: super::Pose, out: &mut Vec<Packet>) {
    let mut animation = Packet::new(0x1b);
    animation.uint(actor);
    animation.raw(&[65, 0, 0]);
    out.push(animation);
    let mut sound = Packet::new(0x19);
    sound.int(1052);
    for v in pose.feet() {
        sound.float(v);
    }
    sound.int(0);
    out.push(sound);
}

pub(super) fn hurt(actor: u32) -> Packet {
    let mut p = Packet::new(0x1b);
    p.uint(actor);
    p.raw(&[2, 0, 0]);
    p
}
pub(super) fn attributes(actor: u32, v: super::Vitals, xp: Experience) -> Packet {
    let mut p = Packet::new(0x1d);
    p.uint(actor);
    let entries = [
        ("health", v.max_health, 20.0),
        ("follow_range", 2048.0, 16.0),
        ("knockback_resistance", 1.0, 0.0),
        ("movement", f32::MAX, 0.1),
        ("attack_damage", f32::MAX, 1.0),
        ("absorption", f32::MAX, 0.0),
        ("player.hunger", 20.0, 20.0),
        ("player.saturation", 20.0, 20.0),
        ("player.exhaustion", 5.0, 0.0),
        ("player.level", 24791.0, 0.0),
        ("player.experience", 1.0, 0.0),
    ];
    p.uint(entries.len() as u32);
    for (name, max, default) in entries {
        let current = match name {
            "health" => v.health,
            "movement" => v.speed,
            "absorption" => v.absorption,
            "player.hunger" => v.food_level as f32,
            "player.saturation" => v.food_saturation_level,
            "player.exhaustion" => v.food_exhaustion_level,
            "player.level" => xp.level as f32,
            "player.experience" => xp.progress,
            _ => default,
        };
        for value in [0.0, max, current, 0.0, max, default] {
            p.float(value)
        }
        p.string(&format!("minecraft:{name}"));
        p.uint(0); // modifiers
    }
    p.uint(0); // tick
    p
}

pub(super) fn abilities(actor: u32, mode: &GameMode, op: bool, creative_flight: bool) -> Packet {
    let mut p = Packet::new(0xbb);
    write_abilities(&mut p, actor, mode, op, creative_flight);
    p
}
pub(super) fn write_abilities(
    p: &mut Packet,
    actor: u32,
    mode: &GameMode,
    op: bool,
    creative_flight: bool,
) {
    let spectator = *mode == GameMode::Spectator;
    p.raw(&i64::from(actor).to_le_bytes());
    p.raw(&[1 + op as u8, op as u8, 1 + spectator as u8]);
    p.raw(&1u16.to_le_bytes()); // base layer
    const ALL: u32 = (1 << 20) - 1;
    const INTERACT: u32 = (1 << 6) - 1;
    const OPERATOR: u32 = 1 << 6;
    const TELEPORT: u32 = 1 << 7;
    const INVULNERABLE: u32 = 1 << 8;
    const FLYING: u32 = 1 << 9;
    const ALLOW_FLIGHT: u32 = 1 << 10;
    const INFINITE: u32 = 1 << 11;
    const NO_CLIP: u32 = 1 << 17;
    let mut enabled = if spectator {
        FLYING | NO_CLIP
    } else {
        INTERACT
    };
    if op {
        enabled |= OPERATOR | TELEPORT;
    }
    if spectator || *mode == GameMode::Creative {
        enabled |= INVULNERABLE | INFINITE;
    }
    if *mode == GameMode::Creative {
        enabled |= ALLOW_FLIGHT;
        if creative_flight {
            enabled |= FLYING;
        }
    }
    p.raw(&ALL.to_le_bytes());
    p.raw(&enabled.to_le_bytes());
    p.float(0.05);
    p.float(1.0);
    p.float(0.1);
    if spectator {
        p.raw(&2u16.to_le_bytes());
        p.raw(&FLYING.to_le_bytes());
        p.raw(&FLYING.to_le_bytes());
        p.raw(&[0; 12]);
    }
}
pub(super) fn initial(
    actor: u32,
    mode: &GameMode,
    op: bool,
    creative_flight: bool,
    xp: Experience,
    vitals: super::Vitals,
) -> [Packet; 3] {
    [
        attributes(actor, vitals, xp),
        abilities(actor, mode, op, creative_flight),
        adventure_settings(),
    ]
}
pub fn mode_change(actor: u32, mode: &GameMode, op: bool, creative_flight: bool) -> [Packet; 3] {
    let mut packet = Packet::new(0x3e);
    packet.int(super::world::mode(mode));
    [
        packet,
        abilities(actor, mode, op, creative_flight),
        adventure_settings(),
    ]
}
fn adventure_settings() -> Packet {
    let mut adventure = Packet::new(0xbc);
    adventure.raw(&[0, 0, 0, 1, 1]);
    adventure
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::wire::Reader;
    #[test]
    fn spectator_can_fly_but_cannot_build() {
        let p = abilities(5, &GameMode::Spectator, false, false);
        let mut r = Reader(&p.0);
        assert_eq!(r.uint().unwrap(), 0xbb);
        assert_eq!(r.take(8).unwrap(), 5i64.to_le_bytes());
        assert_eq!(r.take(3).unwrap(), [1, 0, 2]);
        r.take(6).unwrap();
        let mask = u32::from_le_bytes(r.take(4).unwrap().try_into().unwrap());
        assert_eq!(mask & (255 | (1 << 10)), 0);
        assert_ne!(mask & (1 << 9), 0);
        assert_ne!(mask & (1 << 17), 0);
        assert_eq!(r.0.len(), 34);
    }
}
