//! A pig owns one seat. The server drives it from the rider's yaw, never
//! trusting predicted vehicle positions or IDs supplied by the client.
use super::{roll, Animal, Arc, Game, GameMode, HashMap, Session, Slot};
use crate::bedrock::{wire::Packet, world::EYE_HEIGHT};
use uuid::Uuid;

pub(in crate::bedrock) const SEAT: f32 = 0.63;
// Entity.getMountedOffset in PowerNukkitX adds the seated player's eye
// offset to the pig seat. Physics still uses the seat above the pig's feet.
pub(in crate::bedrock) const RIDER_OFFSET: f32 = SEAT + EYE_HEIGHT * 0.75308642;
pub(super) const STICK: &str = "minecraft:carrot_on_a_stick";

#[derive(Default)]
pub(super) struct Seat {
    pub rider: Option<(Uuid, u32)>,
    pub drive: Option<(f32, f32)>,
    boost: u16,
    duration: u16,
}

impl Animal {
    pub(super) fn mount(&mut self, game: &Game, player: &mut Slot, id: u32) {
        if !self.saddled
            || self.seat.rider.is_some()
            || player.movement.vehicle.is_some()
            || player.movement.sneaking
            || player.movement.sneak_pressed
        {
            return;
        }
        self.seat.rider = Some((player.player.uuid, player.actor));
        if !self.clear(&game.terrain, self.position) {
            self.seat.rider = None;
            return;
        }
        player.movement.boat_seat = None;
        player.movement.vehicle = Some(id);
        player.fall_distance = 0.;
        player.eating = None;
        player.cancel_mining();
        self.position_rider(player);
    }

    fn position_rider(&self, p: &mut Slot) {
        let [x, y, z] = self.position;
        p.pose.position = [x, y + SEAT + EYE_HEIGHT, z];
    }

    pub(super) fn drive(&mut self, id: u32, players: &mut HashMap<Uuid, Slot>) {
        let Some((uuid, actor)) = self.seat.rider else {
            return;
        };
        let Some(p) = players.get_mut(&uuid).filter(|p| p.actor == actor) else {
            self.seat = Seat::default();
            return;
        };
        if p.movement.vehicle != Some(id)
            || !p.active
            || p.dead
            || p.mode == GameMode::Spectator
            || self.dying > 0
            || !self.saddled
            || p.movement.sneaking
            || p.movement.sneak_pressed
        {
            if p.movement.vehicle == Some(id) {
                p.movement.vehicle = None;
            }
            self.seat = Seat::default();
            return;
        }
        let mut speed = 0.105;
        if self.seat.boost > 0 {
            let fraction = f32::from(self.seat.boost) / f32::from(self.seat.duration);
            speed *= 1. + 1.15 * (fraction * std::f32::consts::PI).sin();
            self.seat.boost -= 1;
        }
        self.seat.drive = (p.inventory.hand().stack.item.equipment_name() == Some(STICK))
            .then_some((p.pose.rotation[1], speed));
    }

    pub(super) fn carry(&mut self, players: &mut HashMap<Uuid, Slot>) {
        if let Some((uuid, _)) = self.seat.rider {
            if let Some(p) = players.get_mut(&uuid) {
                self.position_rider(p);
                if self.position[1] < -64. {
                    p.movement.vehicle = None;
                }
            }
        }
    }
}

impl Slot {
    pub(in crate::bedrock) fn boost_pig(&mut self, game: &Game) {
        let Some(id) = self.movement.vehicle else {
            return;
        };
        let mut animals = game.animals.actors.lock().unwrap();
        let Some(pig) = animals.get_mut(&id) else {
            return;
        };
        if pig.seat.rider != Some((self.player.uuid, self.actor))
            || pig.seat.boost > 0
            || pig.dying > 0
        {
            return;
        }
        if self.finite() {
            if !Arc::make_mut(&mut self.inventory).spend_boost() {
                return;
            }
            self.inventory_dirty = true;
        }
        pig.seat.duration = 140 + roll(841) as u16;
        pig.seat.boost = pig.seat.duration;
        pig.sound(game, "boost");
    }
}

impl Session<'_> {
    pub(in crate::bedrock) fn leave_vehicle(&self, target: u64) {
        let mut players = self.game.players.lock().unwrap();
        let p = players
            .get_mut(&self.player.as_ref().unwrap().uuid)
            .unwrap();
        if p.movement.vehicle.map(u64::from) == Some(target) {
            p.movement.boat_seat = None;
            p.movement.vehicle = None;
        }
    }
}

pub(super) fn link(pig: u32, rider: u32, mount: bool) -> Packet {
    let mut p = Packet::new(0x29);
    p.int(pig as i32);
    p.int(rider as i32);
    p.raw(&[u8::from(mount), 1, 1]);
    p.float(0.);
    p
}
