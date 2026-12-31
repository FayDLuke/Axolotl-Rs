//! Protocol 2259. Each session tracks only actors in chunks it has received.
use super::{Animal, Animals, Point, Species};
use crate::bedrock::{wire::Packet, world::View};
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::bedrock) struct Visible(HashMap<u32, Snapshot>);

#[derive(Clone, Copy)]
struct Snapshot {
    position: Point,
    yaw: u8,
    grounded: bool,
    health: f32,
    sheared: bool,
    grazing: bool,
}
impl Animal {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            position: self.position,
            yaw: (self.yaw.rem_euclid(360.) * 256. / 360.) as u8,
            grounded: self.motion.grounded,
            health: self.health,
            sheared: self.sheared,
            grazing: self.motion.grazing > 0,
        }
    }

    fn metadata(&self, p: &mut Packet) {
        let sheep = self.species == Species::Sheep;
        p.uint(if sheep { 4 } else { 3 });
        p.raw(&[0, 7, 7]); // FLAGS, duplicated type tag
        let flags = (1u64 << 35) | (1 << 48) | (1 << 49) | (u64::from(self.sheared) << 31);
        p.ulong(flags << 1);
        if sheep {
            p.raw(&[3, 0, 0, self.color]);
        }
        p.raw(&[53, 3, 3]);
        p.float(0.9);
        p.raw(&[54, 3, 3]);
        p.float(self.species.height());
    }

    fn spawn(&self, id: u32) -> Packet {
        let mut p = Packet::new(0x0d);
        p.int(id as i32);
        p.uint(id);
        p.string(self.species.name());
        for f in self.position {
            p.float(f);
        }
        p.raw(&[0; 16]); // motion and pitch
        for _ in 0..3 {
            p.float(self.yaw);
        }
        p.uint(1);
        p.string("minecraft:health");
        p.float(0.);
        p.float(self.health);
        p.float(self.species.health());
        self.metadata(&mut p);
        p.raw(&[0; 4]); // property lists, entity links, passenger flag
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
        let animals = pool.0.lock().unwrap();
        self.0.retain(|&id, _| {
            if animals.get(&id).is_some_and(|a| view.contains(a.block())) {
                return true;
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
                continue;
            };
            if old.health != now.health {
                out.push(a.health_update(id));
                out.push(event(id, if a.dying > 0 { 3 } else { 2 }));
            }
            if a.dying > 0 {
                continue;
            }
            if !old.grazing && now.grazing {
                out.push(event(id, 10));
            }
            if old.sheared != now.sheared {
                let mut p = Packet::new(0x27);
                p.uint(id);
                a.metadata(&mut p);
                p.raw(&[0; 3]);
                out.push(p);
            }
            if old.position != now.position || old.yaw != now.yaw || old.grounded != now.grounded {
                let mut p = Packet::new(0x12);
                p.uint(id);
                p.raw(&[u8::from(now.grounded)]);
                for f in now.position {
                    p.float(f);
                }
                p.raw(&[0, now.yaw, now.yaw]);
                out.push(p);
            }
        }
    }
}
