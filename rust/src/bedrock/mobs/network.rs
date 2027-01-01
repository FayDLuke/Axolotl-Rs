//! Protocol 2259. Each session tracks only actors in chunks it has received.
use super::{Animal, Animals, Point, Species};
use crate::bedrock::{wire::Packet, world::View};
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::bedrock) struct Visible(HashMap<u32, Snapshot>, HashMap<super::Pos, Species>);

#[derive(Clone, Copy)]
struct Snapshot {
    species: Species,
    flags: u64,
    aim: Option<u32>,
    velocity: Point,
    armor: u8,
    position: Point,
    rotation: [u8; 3],
    hit_id: u32,
    grounded: bool,
    health: f32,
    fuse: u8,
    rider: Option<u32>,
    holder: Option<u32>,
    color: u8,
    baby: bool,
    feeds: u8,
    love: u16,
    grazing: bool,
}
impl Animal {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            species: self.species,
            flags: self.flags(),
            aim: self.motion.draw.map(|(id, _)| id),
            velocity: self.motion.velocity,
            armor: self.traits.gear.mask(),
            position: self.position,
            rotation: [
                self.motion.steering.pitch,
                self.yaw,
                self.yaw + self.motion.steering.neck,
            ]
            .map(|angle| (angle.rem_euclid(360.) * 256. / 360.) as u8),
            hit_id: self.motion.steering.hit_id,
            grounded: self.motion.grounded,
            health: self.health,
            fuse: self.fuse,
            holder: self.holder,
            rider: self.seat.rider.map(|(_, actor)| actor),
            color: self.color,
            baby: self.baby(),
            feeds: self.life.feeds,
            love: self.life.love,
            grazing: self.motion.grazing > 0,
        }
    }

    fn flags(&self) -> u64 {
        let [dx, _, dz] = self.motion.velocity;
        let converting = match self.species {
            Species::Zombie | Species::Husk => self.traits.conversion >= 600,
            Species::Drowned => self.traits.conversion >= 140,
            _ => false,
        };
        u64::from(self.fire > 0)
            | (u64::from(self.fuse > 0) << 10)
            | (u64::from(self.species.spider()) << 19)
            | (u64::from(self.motion.climbing) << 18)
            | (u64::from(self.holder.is_some()) << 30)
            | (1u64 << 35)
            | (1 << 48)
            | (1 << 49)
            | (u64::from(self.sheared) << 31)
            | (u64::from(self.baby()) << 11)
            | (u64::from(self.saddled) << 8)
            | (u64::from(self.life.love > 0) << 7)
            | (u64::from(converting) << 12)
            | (u64::from(dx.abs() + dz.abs() > 0.001) << 34)
            | (u64::from(self.motion.contact.submerged && !self.motion.grounded) << 57)
    }

    fn metadata(&self, p: &mut Packet, reset_lead: bool) {
        let ranged = self.species.archer() || self.trident;
        let sheep = self.species == Species::Sheep;
        p.uint(
            4 + 2 * u32::from(ranged)
                + u32::from(self.species == Species::Creeper)
                + u32::from(sheep)
                + u32::from(reset_lead || self.holder.is_some()),
        );
        p.raw(&[0, 7, 7]); // FLAGS, duplicated type tag
        p.ulong(self.flags() << 1);
        if ranged {
            // TARGET_EID and FLAGS2. Reset both on release or interrupted draw.
            p.raw(&[6, 7, 7]);
            p.ulong(self.motion.draw.map_or(0, |(id, _)| u64::from(id) << 1));
            p.raw(&[92, 7, 7]);
            p.ulong(u64::from(self.motion.draw.is_some()) << (88 - 64 + 1));
        }
        if sheep {
            p.raw(&[3, 0, 0, self.color]);
        }
        if reset_lead || self.holder.is_some() {
            p.raw(&[37, 7, 7]);
            p.ulong(self.holder.map_or(1, |id| u64::from(id) << 1));
        }
        p.raw(&[38, 3, 3]);
        p.float(self.scale());
        p.raw(&[53, 3, 3]);
        p.float(2. * self.radius());
        p.raw(&[54, 3, 3]);
        p.float(self.height());
        if self.species == Species::Creeper {
            p.raw(&[55, 2, 2]);
            p.int(i32::from(self.fuse));
        }
    }

    fn properties(&self, p: &mut Packet) {
        if self.species.voices() > 1 {
            p.uint(2);
            for (index, value) in [self.traits.climate, self.traits.voice]
                .into_iter()
                .enumerate()
            {
                p.uint(index as u32);
                p.int(i32::from(value));
            }
        } else {
            p.uint(0);
        }
        p.uint(0);
    }

    fn spawn(&self, id: u32) -> Packet {
        let mut p = Packet::new(0x0d);
        p.int(id as i32);
        p.uint(id);
        p.string(self.species.name());
        for f in self.position {
            p.float(f);
        }
        for component in self.motion.velocity {
            p.float(component);
        }
        p.float(self.motion.steering.pitch);
        p.float(self.yaw);
        p.float(self.yaw + self.motion.steering.neck);
        p.float(self.yaw);
        p.uint(1);
        p.string("minecraft:health");
        p.float(0.);
        p.float(self.health);
        p.float(self.species.health());
        self.metadata(&mut p, false);
        self.properties(&mut p);
        p.raw(&[0; 2]); // entity links and passenger flag
        p
    }

    fn health_update(&self, id: u32) -> Packet {
        let mut p = Packet::new(0x1d);
        p.uint(id);
        p.uint(1);
        let max = self.species.health();
        for value in [0., max, self.health, 0., max, max] {
            p.float(value);
        }
        p.string("minecraft:health");
        p.raw(&[0, 0]);
        p
    }
}

fn event(id: u32, code: u8) -> Packet {
    let mut p = Packet::new(0x1b);
    p.uint(id);
    p.raw(&[code, 0, 0]);
    p
}

impl Visible {
    pub(in crate::bedrock) fn contains(&self, id: u32) -> bool {
        self.0.contains_key(&id)
    }
    pub(in crate::bedrock) fn update(
        &mut self,
        pool: &Animals,
        view: &View,
        out: &mut Vec<Packet>,
    ) {
        {
            let spawners = pool.spawners.lock().unwrap();
            self.1
                .retain(|pos, _| view.contains(*pos) && spawners.contains_key(pos));
            for s in spawners.values() {
                if view.contains(s.pos) && self.1.insert(s.pos, s.species) != Some(s.species) {
                    out.push(s.packet());
                }
            }
        }
        let animals = pool.actors.lock().unwrap();
        self.0.retain(|&id, snapshot| {
            if animals
                .get(&id)
                .is_some_and(|a| view.contains(a.block()) && snapshot.species == a.species)
            {
                return true;
            }
            if let Some(actor) = snapshot.rider {
                out.push(super::riding::link(id, actor, false));
            }
            let mut p = Packet::new(0x0e);
            p.int(id as i32);
            out.push(p);
            false
        });
        for (&id, a) in animals.iter() {
            if !view.contains(a.block()) || (a.dying > 0 && !self.contains(id)) {
                continue;
            }
            let now = a.snapshot();
            let Some(old) = self.0.insert(id, now) else {
                out.push(a.spawn(id));
                if let Some(name) = a.weapon() {
                    use crate::bedrock::inventory::{Hand, Item, Stack};
                    let weapon = Hand {
                        slot: 0,
                        stack: Stack::loose(Item::by_name(name).unwrap(), 1),
                    };
                    out.push(weapon.equipment(id));
                }
                if now.armor != 0 {
                    out.push(a.traits.gear.packet(id));
                }
                if a.traits.shell {
                    use crate::bedrock::inventory::{Item, Stack};
                    let mut offhand = Packet::new(0x1f);
                    offhand.uint(id);
                    Stack::loose(Item::by_name("nautilus_shell").unwrap(), 1).write(&mut offhand);
                    offhand.raw(&[0, 0, 119]);
                    out.push(offhand);
                }
                if let Some(actor) = now.rider {
                    out.push(super::riding::link(id, actor, true));
                }
                continue;
            };
            if old.armor != now.armor {
                out.push(a.traits.gear.packet(id));
            }
            if old.rider != now.rider {
                if let Some(actor) = old.rider {
                    out.push(super::riding::link(id, actor, false));
                }
                if let Some(actor) = now.rider {
                    out.push(super::riding::link(id, actor, true));
                }
            }
            if old.health != now.health {
                out.push(a.health_update(id));
                out.push(event(id, if a.dying > 0 { 3 } else { 2 }));
            }
            if a.dying > 0 {
                continue;
            }
            // Keep impulse packets distinct from walking. Supply the horizontal
            // velocity when a walk starts, stops or changes direction/speed.
            let hit = old.hit_id != now.hit_id;
            if !hit
                && old.grounded
                && !now.grounded
                && a.motion.falling > 0.
                && a.motion.contact.kind.is_none()
                && !a.motion.climbing
            {
                out.push(event(id, 1)); // JUMP
            }
            let velocity = if hit {
                a.motion.steering.hit_velocity
            } else {
                now.velocity
            };
            let walking = now.grounded && old.grounded && a.motion.contact.kind.is_none();
            let changed = [0, 2]
                .into_iter()
                .any(|i| (old.velocity[i] - velocity[i]).abs() > 0.015);
            let moving_changed = (old.flags ^ now.flags) & (1 << 34) != 0;
            if hit || (walking && (moving_changed || changed)) {
                let mut p = Packet::new(0x28); // SetActorMotion
                p.uint(id);
                for component in velocity {
                    p.float(component);
                }
                p.uint(0);
                out.push(p);
            } else if walking {
                // Compare gradual turns and acceleration against the last
                // velocity the viewer received, not just the preceding tick.
                self.0.get_mut(&id).unwrap().velocity = old.velocity;
            }
            if !old.grazing && now.grazing {
                out.push(event(id, 10));
            }
            if now.love > 0 && (old.love == 0 || old.love.div_ceil(10) != now.love.div_ceil(10)) {
                out.push(event(id, 21));
            }
            if old.feeds != now.feeds {
                out.push(event(id, 60));
            }
            if old.baby && !now.baby {
                out.push(event(id, 76));
            }
            if old.flags != now.flags
                || old.aim != now.aim
                || old.holder != now.holder
                || (old.fuse != now.fuse && (old.fuse == 0 || now.fuse % 5 == 0))
                || old.color != now.color
            {
                let mut p = Packet::new(0x27);
                p.uint(id);
                a.metadata(&mut p, old.holder.is_some());
                a.properties(&mut p);
                p.uint(0);
                out.push(p);
            }
            if old.position != now.position
                || old.rotation != now.rotation
                || old.grounded != now.grounded
            {
                let mut p = Packet::new(0x12);
                p.uint(id);
                p.raw(&[u8::from(now.grounded)]);
                for f in now.position {
                    p.float(f);
                }
                p.raw(&now.rotation);
                out.push(p);
            }
        }
    }
}

// Network little-endian NBT. Property indices in AddActor/SetActorData are
// positional and must agree with SyncActorProperty for each entity type.
pub(in crate::bedrock) fn property_definitions() -> [Packet; 3] {
    [Species::Cow, Species::Pig, Species::Chicken].map(|kind| {
        let voices: &[&str] = match kind {
            Species::Pig => &["default", "big", "mini"],
            Species::Chicken => &["default", "picky"],
            _ => &["default", "moody"],
        };
        let mut p = Packet::new(0xa5);
        p.raw(&[10, 0, 9]);
        p.string("properties");
        p.raw(&[10]);
        p.int(2);
        for (name, values) in [
            (
                "minecraft:climate_variant",
                &["temperate", "warm", "cold"][..],
            ),
            ("minecraft:sound_variant", voices),
        ] {
            p.raw(&[8]);
            p.string("name");
            p.string(name);
            p.raw(&[3]);
            p.string("type");
            p.int(3);
            p.raw(&[9]);
            p.string("enum");
            p.raw(&[8]);
            p.int(values.len() as i32);
            for v in values {
                p.string(v);
            }
            p.raw(&[0]);
        }
        p.raw(&[8]);
        p.string("type");
        p.string(kind.name());
        p.raw(&[0]);
        p
    })
}
