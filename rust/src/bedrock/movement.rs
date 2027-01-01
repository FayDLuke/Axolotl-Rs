//! PlayerAuthInput transitions shared by gameplay and entity metadata.
use super::{wire::Reader, world::EYE_HEIGHT, world_event::Kind, Game, Pose, Slot};
use anyhow::{ensure, Result};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct InputFlags(u128);

impl InputFlags {
    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let count = r.uint()?;
        ensure!(count <= 66, "too many input flags");
        let mut flags = 0u128;
        for _ in 0..count {
            let flag = r.int()?;
            ensure!(
                (0..66).contains(&flag) && (flags & (1 << flag)) == 0,
                "invalid input flag"
            );
            flags |= 1 << flag;
        }
        Ok(Self(flags))
    }
    pub(super) fn has(self, flag: u8) -> bool {
        self.0 & (1 << flag) != 0
    }
    // InGamePacketHandler::resolveOnOffInputFlags ignores both bits set.
    fn toggle(self, start: u8, stop: u8, previous: bool) -> bool {
        if self.has(start) == self.has(stop) {
            previous
        } else {
            self.has(start)
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Movement {
    last: InputFlags,
    pub vehicle: Option<u32>,
    pub boat_seat: Option<(u8, bool)>,
    pub boat_input: (f32, f32, u8),
    pub sprinting: bool,
    pub sneaking: bool,
    pub swimming: bool,
    pub gliding: bool,
    pub creative_flight: bool,
    pub sneak_pressed: bool,
    origin: Option<[f32; 2]>,
}

impl Slot {
    pub(super) fn eye_pose(&self) -> Pose {
        let mut eye = self.pose;
        eye.position[1] += self.movement.eye_height() - EYE_HEIGHT;
        eye
    }

    pub(super) fn apply_input(&mut self, flags: InputFlags, game: &Game) {
        let [x, _, z] = self.pose.position;
        self.movement.origin.get_or_insert([x, z]);
        if flags == self.movement.last {
            return;
        }
        self.movement.last = flags;
        self.movement.sneak_pressed = flags.has(8);
        self.movement.sneaking = flags.toggle(27, 28, self.movement.sneaking);
        self.movement.swimming = flags.toggle(29, 30, self.movement.swimming);
        self.movement.gliding = flags.toggle(32, 33, self.movement.gliding);
        if self.mode == super::GameMode::Creative {
            let flight = flags.toggle(42, 43, self.movement.creative_flight);
            if flight != self.movement.creative_flight {
                self.movement.creative_flight = flight;
                self.fall_distance = 0.;
            }
        }
        let sprint = flags.toggle(25, 26, self.movement.sprinting)
            && (!self.finite() || self.vitals.food_level > 6);
        self.set_sprinting(sprint);
        if flags.has(31) && self.finite() {
            self.vitals.exhaust(if sprint { 0.2 } else { 0.05 });
        }
        if flags.has(39) {
            self.swings = self.swings.wrapping_add(1);
            let mut pos = self.pose.position;
            pos[1] -= EYE_HEIGHT;
            game.emit(pos, Kind::PlayerSound("attack.nodamage"), -1);
        }
    }

    fn set_sprinting(&mut self, sprint: bool) {
        if self.movement.sprinting != sprint {
            self.movement.sprinting = sprint;
            self.recalculate_effects();
        }
    }

    // Player::processMostRecentMovements charges horizontal displacement
    // once per server tick. Never charge for teleports or camera rotation.
    pub(super) fn tick_movement(&mut self) {
        let origin = self.movement.origin.take();
        if self.movement.sprinting && self.finite() {
            if let Some([x, z]) = origin {
                let Pose {
                    position: [nx, _, nz],
                    ..
                } = self.pose;
                self.vitals.exhaust(0.01 * (nx - x).hypot(nz - z));
            }
            if self.vitals.food_level <= 6 {
                self.set_sprinting(false);
            }
        }
    }
}

impl Movement {
    // Human::getInitialSizeInfo, getSneakOffset and Living::recalculateSize.
    // The network position remains 1.62 above the feet for every pose.
    pub(super) fn height(self) -> f32 {
        if self.swimming || self.gliding {
            0.6
        } else if self.sneaking {
            1.49
        } else {
            1.8
        }
    }
    pub(super) fn eye_height(self) -> f32 {
        if self.swimming || self.gliding {
            0.54
        } else if self.sneaking {
            1.31
        } else {
            EYE_HEIGHT
        }
    }

    pub(super) fn teleported(&mut self) {
        self.vehicle = None;
        self.boat_seat = None;
        self.origin = None;
    }
}
