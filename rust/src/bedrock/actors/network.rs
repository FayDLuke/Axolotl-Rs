//! Per-viewer spawn, metadata, seat links, movement and despawn.
use super::*;
use crate::bedrock::world::View;
#[derive(Default)]
pub(in crate::bedrock) struct Visible(HashMap<u32, Snapshot>);
#[derive(Default)]
struct Snapshot {
    pos: Point,
    angle: u8,
    riders: [Option<u32>; 2],
    paddles: [f32; 2],
    fuse: u8,
}

fn link(id: u32, rider: u32, kind: u8) -> Packet {
    let mut p = Packet::new(0x29);
    p.int(id as i32);
    p.int(rider as i32);
    p.raw(&[kind, 1, 1]);
    p.float(0.);
    p
}

impl Actor {
    fn snapshot(&self) -> Snapshot {
        let mut s = Snapshot {
            pos: self.position,
            ..Default::default()
        };
        match &self.kind {
            Body::Shot(_) => s.angle = (self.yaw.rem_euclid(360.) * 256. / 360.) as u8,
            Body::Tnt(t) => s.fuse = t.fuse,
            Body::Boat(b) => {
                s.paddles = b.paddles;
                s.angle = ((self.yaw + 90.).rem_euclid(360.) * 256. / 360.) as u8;
                s.pos[1] += 0.37;
                for (i, (_, actor)) in b.riders.iter().enumerate() {
                    s.riders[i] = Some(*actor);
                }
            }
        }
        s
    }
    fn metadata(&self, p: &mut Packet) {
        let boat = matches!(self.kind, Body::Boat(_));
        if let Body::Shot(s) = &self.kind {
            s.metadata(p);
            return;
        }
        p.uint(if boat { 6 } else { 4 });
        p.raw(&[0, 7, 7]);
        let flags = (1u64 << 48) | (1 << 49) | if boat { 1 << 44 } else { 1 << 10 };
        p.ulong(flags << 1);
        p.raw(&[53, 3, 3]);
        p.float(if boat { 1.3 } else { 0.98 });
        p.raw(&[54, 3, 3]);
        p.float(if boat { 0.5 } else { 0.98 });
        match &self.kind {
            Body::Shot(_) => unreachable!(),
            Body::Tnt(t) => {
                p.raw(&[55, 2, 2]);
                p.int(i32::from(t.fuse));
            }
            Body::Boat(b) => {
                p.raw(&[2, 2, 2]);
                p.int(i32::from(b.variant));
                for (key, time) in [13, 14].into_iter().zip(b.paddles) {
                    p.raw(&[key, 3, 3]);
                    p.float(time);
                }
            }
        }
    }
    fn spawn(&self, id: u32, s: &Snapshot) -> Packet {
        let mut p = Packet::new(0x0d);
        p.int(id as i32);
        p.uint(id);
        let boat = matches!(self.kind, Body::Boat(_));
        p.string(match &self.kind {
            Body::Boat(_) => "minecraft:boat",
            Body::Tnt(_) => "minecraft:tnt",
            Body::Shot(s) => s.name,
        });
        for f in s.pos {
            p.float(f);
        }
        if let Body::Shot(s) = &self.kind {
            for v in s.velocity {
                p.float(v);
            }
            p.float(0.);
        } else {
            p.raw(&[0; 16]);
        }
        for _ in 0..3 {
            p.float(if boat { self.yaw + 90. } else { 0. });
        }
        p.uint(0);
        self.metadata(&mut p);
        p.raw(&[0; 4]);
        p
    }
}

impl Visible {
    pub(in crate::bedrock) fn contains(&self, id: u32) -> bool {
        self.0.contains_key(&id)
    }
    pub(in crate::bedrock) fn update(
        &mut self,
        actors: &Actors,
        view: &View,
        out: &mut Vec<Packet>,
    ) {
        let pool = actors.pool.lock().unwrap();
        self.0.retain(|&id, s| {
            if pool
                .get(&id)
                .is_some_and(|a| view.contains(cell(a.position)))
            {
                return true;
            }
            for rider in s.riders.iter().flatten() {
                out.push(link(id, *rider, 0));
            }
            let mut p = Packet::new(0x0e);
            p.int(id as i32);
            out.push(p);
            false
        });
        for (&id, a) in pool.iter() {
            if !view.contains(cell(a.position)) {
                continue;
            }
            let now = a.snapshot();
            let old = self.0.get(&id);
            if let Some(old) = old {
                if old.paddles != now.paddles || (now.fuse != old.fuse && now.fuse % 5 == 0) {
                    let mut p = Packet::new(0x27);
                    p.uint(id);
                    a.metadata(&mut p);
                    p.raw(&[0; 3]);
                    out.push(p);
                }
                if old.pos != now.pos || old.angle != now.angle {
                    let mut p = Packet::new(0x12);
                    p.uint(id);
                    p.raw(&[0]);
                    for v in now.pos {
                        p.float(v);
                    }
                    p.raw(&[0, now.angle, now.angle]);
                    out.push(p);
                }
            } else {
                out.push(a.spawn(id, &now));
            }
            let before = old.map(|s| s.riders).unwrap_or_default();
            if before != now.riders {
                for (i, rider) in before.into_iter().enumerate() {
                    if rider != now.riders[i] {
                        if let Some(actor) = rider {
                            out.push(link(id, actor, 0));
                        }
                    }
                }
                for (i, rider) in now.riders.into_iter().enumerate() {
                    if rider != before[i] {
                        if let Some(actor) = rider {
                            out.push(link(id, actor, 1 + i as u8));
                        }
                    }
                }
            }
            self.0.insert(id, now);
        }
    }
}
