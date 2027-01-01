//! Transient events for viewers of a loaded chunk (Bedrock protocol 2259).
use super::{wire::Packet, world::View, Game};
use tokio::sync::broadcast;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Level(i32),
    Lid(super::Pos),
    Sound(&'static str),
    Play(&'static str),
    AnimalSound(&'static str, &'static str, bool),
    PlayerSound(&'static str),
    Animation(u32, u8),
    ArmSwing(u32),
    Eating(u32),
}

#[derive(Clone, Copy)]
pub(super) struct WorldEvent {
    position: [f32; 3],
    kind: Kind,
    data: i32,
}

impl Game {
    pub(super) fn emit(&self, position: [f32; 3], kind: Kind, data: i32) {
        let _ = self.world_events.send(WorldEvent {
            position,
            kind,
            data,
        });
    }
}

pub(super) fn level_event(id: i32, position: [f32; 3], data: i32) -> Packet {
    let mut p = Packet::new(0x19);
    p.int(id);
    for n in position {
        p.float(n);
    }
    p.int(data);
    p
}

// LevelSoundEventPacket::nonActorSound. Protocol 2259 uses a string sound
// name and a fixed-width little-endian actor ID, even for non-actor sounds.
fn sound(name: &str, entity: &str, position: [f32; 3], data: i32, baby: bool) -> Packet {
    let mut p = Packet::new(0x7b);
    p.string(name);
    for n in position {
        p.float(n);
    }
    p.int(data);
    p.string(entity);
    p.raw(&[u8::from(baby), 0]);
    p.raw(&(-1i64).to_le_bytes());
    p.raw(&[0]); // no fire position
    p
}

// PlaySoundPacket accepts resource sound names directly. LevelSoundEvent
// needs a material runtime ID to resolve a generic door event.
fn play_sound(name: &str, position: [f32; 3]) -> Packet {
    let mut p = Packet::new(0x56);
    p.string(name);
    for f in position {
        p.int((f * 8.) as i32);
    }
    p.float(1.);
    p.float(1.);
    p.raw(&[0; 6]); // loop count, range override and four optional fields
    p
}

pub(super) fn receive(
    rx: &mut broadcast::Receiver<WorldEvent>,
    view: &View,
    out: &mut Vec<Packet>,
) {
    for _ in 0..512 {
        let WorldEvent {
            position,
            kind,
            data,
        } = match rx.try_recv() {
            Ok(p) => p,
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        };
        if view.contains(position.map(|v| v.floor() as i32)) {
            out.push(match kind {
                Kind::ArmSwing(actor) => {
                    let mut packet = Packet::new(0x1b);
                    packet.uint(actor);
                    packet.raw(&[4, 0, 0]);
                    packet
                }
                Kind::Eating(actor) => {
                    let mut packet = Packet::new(0x1b);
                    packet.uint(actor);
                    packet.raw(&[57]);
                    packet.int(data);
                    packet.raw(&[0]);
                    packet
                }
                Kind::Lid(pos) => {
                    let mut packet = Packet::new(0x1a);
                    for n in pos {
                        packet.int(n);
                    }
                    packet.int(1);
                    packet.int(data);
                    packet
                }
                Kind::Level(id) => level_event(id, position, data),
                Kind::Play(name) => play_sound(name, position),
                Kind::Sound(name) => sound(name, ":", position, data, false),
                Kind::AnimalSound(name, species, baby) => {
                    sound(name, species, position, data, baby)
                }
                Kind::PlayerSound(name) => sound(name, "minecraft:player", position, data, false),
                Kind::Animation(actor, action) => {
                    super::combat::animation(actor, action, data as f32)
                }
            });
        }
    }
}
