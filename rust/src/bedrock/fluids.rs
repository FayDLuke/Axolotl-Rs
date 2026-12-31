//! Overworld liquid updates adapted from PowerNukkitX BlockLiquid.
//! A depth of zero is a source. Bit 3 distinguishes falling columns.
use super::{
    inventory::Item, states, vitals::Cause, world::AIR, world_event::Kind, Game, Pos, Slot, Terrain,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Fluid {
    Water,
    Lava,
}
use Fluid::*;

pub(super) fn liquid(id: i32) -> Option<Fluid> {
    match states::name(id)? {
        "water" => Some(Water),
        "lava" => Some(Lava),
        _ => None,
    }
}
pub(super) fn depth(id: i32) -> u8 {
    states::number(id, "liquid_depth").unwrap_or(0)
}
pub(super) fn surface(y: i32, id: i32) -> f32 {
    let level = depth(id);
    y as f32 + 1. - f32::from(if level >= 8 { 1 } else { level + 1 }) / 9.
}
pub(super) fn adjacent([x, y, z]: Pos) -> [Pos; 6] {
    [
        [x, y - 1, z],
        [x, y + 1, z],
        [x - 1, y, z],
        [x + 1, y, z],
        [x, y, z - 1],
        [x, y, z + 1],
    ]
}
fn block(name: &str) -> i32 {
    Item::by_name(name).expect("liquid product").block as i32
}
pub(super) fn cooled(id: i32) -> i32 {
    block(if depth(id) == 0 {
        "obsidian"
    } else {
        "cobblestone"
    })
}

impl Fluid {
    pub(super) fn delay(self) -> u32 {
        if self == Water {
            5
        } else {
            30
        }
    }
    fn step(self) -> u8 {
        if self == Water {
            1
        } else {
            2
        }
    }
    fn state(self, n: u8) -> i32 {
        let base = states::first(if self == Water { "water" } else { "lava" }).unwrap();
        states::set(base, "liquid_depth", n).unwrap()
    }
    // Prefer paths leading to a nearby drop, as in BlockLiquid's slope search.
    fn slope(world: &Terrain, pos: Pos, from: Pos, remaining: u8) -> u8 {
        let cells = adjacent(pos);
        if world.get(cells[0]) == AIR {
            return 0;
        }
        if remaining == 0 {
            return u8::MAX;
        }
        cells[2..]
            .iter()
            .copied()
            .filter(|&p| p != from && world.get(p) == AIR)
            .map(|p| Self::slope(world, p, pos, remaining - 1).saturating_add(1))
            .min()
            .unwrap_or(u8::MAX)
    }
    fn flow(self, world: &Terrain, pos: Pos, n: u8) {
        let old = world.get(pos);
        if old == AIR || (liquid(old) == Some(self) && depth(old) > n && n < 8 && depth(old) < 8) {
            world.change(pos, old, self.state(n));
        }
    }
    pub(super) fn tick(self, game: &Game, pos: Pos, id: i32) {
        let world = &game.terrain;
        let cells = adjacent(pos);
        let below = world.get(cells[0]);
        let above = world.get(cells[1]);
        let sides = &cells[2..];
        let n = depth(id);
        if self == Lava {
            let product = if liquid(below) == Some(Water) {
                Some((cells[0], below, block("stone")))
            } else if cells[1..]
                .iter()
                .any(|&p| liquid(world.get(p)) == Some(Water))
            {
                Some((pos, id, cooled(id)))
            } else {
                None
            };
            if let Some((p, old, new)) = product {
                if world.change(p, old, new) {
                    game.emit(p.map(|v| v as f32 + 0.5), Kind::Sound("fizz"), -1);
                }
                return;
            }
        }
        if n != 0 {
            let mut sources = 0;
            let mut nearest = 8;
            for &p in sides {
                let neighbor = world.get(p);
                if liquid(neighbor) != Some(self) {
                    continue;
                }
                let d = depth(neighbor);
                if d == 0 {
                    sources += 1;
                }
                // A stream spilling over an edge cannot also feed a flat sheet.
                let support = world.get(adjacent(p)[0]);
                if support != AIR
                    && (liquid(support) != Some(self) || (d == 0 && depth(support) == 0))
                {
                    nearest = nearest.min(if d >= 8 { 0 } else { d });
                }
            }
            let supported = below != AIR
                && (liquid(below).is_none() || (liquid(below) == Some(Water) && depth(below) == 0));
            let next = if self == Water && sources >= 2 && supported {
                self.state(0)
            } else if liquid(above) == Some(self) {
                self.state(depth(above) | 8)
            } else if nearest + self.step() < 8 {
                self.state(nearest + self.step())
            } else {
                AIR
            };
            if next != id {
                world.change(pos, id, next);
                return;
            }
        }
        if below == AIR {
            self.flow(world, cells[0], n | 8);
            return;
        } else if liquid(below) == Some(self) && (n != 0 || depth(below) != 0) {
            return;
        }
        let next = if n >= 8 { self.step() } else { n + self.step() };
        if next >= 8 {
            return;
        }
        let mut slopes = [u8::MAX; 4];
        for (i, &p) in sides.iter().enumerate() {
            if world.get(p) == AIR {
                slopes[i] = Self::slope(world, p, pos, if self == Water { 3 } else { 1 });
            }
        }
        let best = *slopes.iter().min().unwrap();
        for (i, &p) in sides.iter().enumerate() {
            if slopes[i] == best {
                self.flow(world, p, next);
            }
        }
    }
}

impl Slot {
    pub(super) fn tick_liquid(&mut self, world: &Terrain) {
        if !self.active || self.dead || !self.finite() {
            self.submerged_ticks = 0;
            return;
        }
        let eyes = self.eye_pose().position;
        let head = eyes.map(|v| v.floor() as i32);
        let water = world.get(head);
        if liquid(water) == Some(Water)
            && eyes[1] < surface(head[1], water)
            && self.effects.level(13) == 0.
        {
            self.submerged_ticks += 1;
            if self.submerged_ticks >= 320 {
                self.hurt(2., Cause::Other);
                self.submerged_ticks = 300;
            }
        } else {
            self.submerged_ticks = 0;
        }
        let feet = self.pose.feet();
        let pos = feet.map(|v| v.floor() as i32);
        let id = world.get(pos);
        match states::name(id) {
            Some("fire" | "soul_fire") if self.effects.level(12) == 0. => {
                self.ignite(8);
                self.hurt(1., Cause::FireTick);
            }
            Some("cactus") => {
                self.hurt(1., Cause::Other);
            }
            Some("sweet_berry_bush") if states::number(id, "growth").is_some_and(|n| n >= 2) => {
                self.hurt(1., Cause::Other);
            }
            _ => {}
        }
        if feet[1] >= surface(pos[1], id) {
            return;
        }
        match liquid(id) {
            Some(Water) => {
                self.vitals.fire_ticks = 0;
                self.fall_distance = 0.;
            }
            Some(Lava) => {
                self.fall_distance = 0.;
                if self.effects.level(12) == 0. {
                    self.ignite(15);
                    self.hurt(4., Cause::Lava);
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn game() -> Game {
        Game::new(&crate::config::Settings::parse("gamemode=survival").unwrap()).unwrap()
    }
    fn tick(g: &Game, ticks: usize) {
        for _ in 0..ticks {
            g.tick_blocks(std::iter::empty());
        }
    }
    #[test]
    fn spread_has_finite_range_and_drains_when_source_is_removed() {
        for (kind, range) in [(Water, 7), (Lava, 3)] {
            let g = game();
            let world = &g.terrain;
            assert!(world.change([0, 4, 0], AIR, kind.state(0)));
            tick(&g, kind.delay() as usize - 1);
            assert_eq!(world.get([1, 4, 0]), AIR);
            tick(&g, 1);
            assert_eq!(world.get([1, 4, 0]), kind.state(kind.step()));
            tick(&g, 200);
            for x in 0..=range {
                assert_eq!(world.get([x, 4, 0]), kind.state(x as u8 * kind.step()));
            }
            assert_eq!(world.get([range + 1, 4, 0]), AIR);
            assert!(world.change([0, 4, 0], kind.state(0), AIR));
            tick(&g, 400);
            assert_eq!(world.counts().changes, 0);
        }
    }
    #[test]
    fn waterfalls_resume_when_unblocked_and_refill_between_two_sources() {
        let g = game();
        let w = &g.terrain;
        assert!(w.change([0, 7, 0], AIR, Water.state(0)));
        tick(&g, 25);
        assert!(depth(w.get([0, 4, 0])) >= 8);
        assert_eq!(w.get([1, 4, 0]), Water.state(1));
        assert!(w.change([0, 7, 0], Water.state(0), AIR));
        tick(&g, 300);
        assert_eq!(w.counts().changes, 0);
        for x in [-1, 1] {
            assert!(w.change([x, 4, 0], AIR, Water.state(0)));
        }
        assert!(w.change([0, 4, 0], AIR, block("stone")));
        tick(&g, 100);
        assert!(w.change([0, 4, 0], block("stone"), AIR));
        tick(&g, 25);
        assert_eq!(w.get([0, 4, 0]), Water.state(0));
    }
    #[test]
    fn lava_water_reactions_distinguish_sources_streams_and_vertical_flow() {
        for (n, y, product) in [(0, 4, "obsidian"), (2, 4, "cobblestone"), (0, 5, "stone")] {
            let g = game();
            let lava = [0, y, 0];
            let water = [i32::from(y == 4), 4, 0];
            g.terrain.change(lava, AIR, Lava.state(n));
            g.terrain.change(water, AIR, Water.state(0));
            tick(&g, 35);
            assert_eq!(
                g.terrain.get(if y == 5 { water } else { lava }),
                block(product)
            );
        }
    }
}
