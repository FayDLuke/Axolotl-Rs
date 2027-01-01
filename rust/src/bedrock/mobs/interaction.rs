//! Touch prompts and authoritative actions share the same eligibility rules.
use super::{dye, roll, Animal, Arc, Change, Game, GameMode, HashMap, Item, Slot, Species, Stack};
use crate::bedrock::wire::Packet;
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Action {
    Feed,
    ToggleGrowth,
    Ignite,
    Dye(u8),
    Milk,
    Shear,
    Saddle,
    Unsaddle,
    Mount,
    Lead,
    Release,
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::Ignite => "action.interact.creeper",
            Self::Feed | Self::ToggleGrowth => "action.interact.feed",
            Self::Dye(_) => "action.interact.dye",
            Self::Milk => "action.interact.milk",
            Self::Shear | Self::Unsaddle => "action.interact.shear",
            Self::Saddle => "action.interact.saddle",
            Self::Mount => "action.interact.ride.horse",
            Self::Lead => "action.interact.leash",
            Self::Release => "action.interact.unleash",
        }
    }
}

#[derive(Default)]
pub(in crate::bedrock) struct Prompt {
    pub target: u32,
    sent: &'static str,
}

impl Prompt {
    pub(in crate::bedrock) fn sync(&mut self, game: &Game, player: &Slot, out: &mut Vec<Packet>) {
        if self.target == 0 && self.sent.is_empty() {
            return;
        }
        let label = game
            .animals
            .actors
            .lock()
            .unwrap()
            .get(&self.target)
            .filter(|a| {
                !player.dead
                    && player.mode != GameMode::Spectator
                    && a.dying == 0
                    && a.reachable(game, player)
            })
            .and_then(|a| a.action(player))
            .map_or("", Action::label);
        let label = if label.is_empty() && self.target != 0 {
            game.boat_prompt(self.target, player)
        } else {
            label
        };
        if label != self.sent {
            self.sent = label;
            let mut p = Packet::new(0x27);
            p.uint(player.actor);
            p.raw(&[1, 100, 4, 4]);
            p.string(label);
            p.raw(&[0; 3]);
            out.push(p);
        }
    }
}

impl Animal {
    fn action(&self, p: &Slot) -> Option<Action> {
        let held = p.inventory.hand().stack.item.vanilla_name();
        if self.species.hostile() {
            return (self.species == Species::Creeper
                && self.fuse == 0
                && held == Some("minecraft:flint_and_steel"))
            .then_some(Action::Ignite);
        }
        if self.baby() && held == Some("minecraft:golden_dandelion") {
            return Some(Action::ToggleGrowth);
        }
        if self.holder == Some(p.actor) && p.inventory.hand().stack.count == 0 {
            return Some(Action::Release);
        }
        if held == Some("minecraft:lead") {
            return (self.holder.is_none() && self.seat.rider.is_none()).then_some(Action::Lead);
        }
        if self.species.likes(held) {
            return (!self.traits.paused && self.life.love == 0 && self.life.rest == 0)
                .then_some(Action::Feed);
        }
        if self.species == Species::Sheep && !self.sheared {
            if let Some(color) = dye(held) {
                return (color != self.color).then_some(Action::Dye(color));
            }
        }
        if self.baby() {
            return None;
        }
        match (self.species, held) {
            (Species::Cow, Some("minecraft:bucket")) => Some(Action::Milk),
            (Species::Sheep, Some("minecraft:shears")) if !self.sheared => Some(Action::Shear),
            (Species::Pig, Some("minecraft:saddle")) if !self.saddled => Some(Action::Saddle),
            (Species::Pig, Some("minecraft:shears"))
                if self.saddled && self.seat.rider.is_none() =>
            {
                Some(Action::Unsaddle)
            }
            (Species::Pig, _)
                if self.saddled
                    && self.seat.rider.is_none()
                    && p.movement.vehicle.is_none()
                    && !p.movement.sneaking
                    && !p.movement.sneak_pressed =>
            {
                Some(Action::Mount)
            }
            _ => None,
        }
    }

    pub(super) fn release_lead(&mut self, game: &Game, sound: &'static str) -> bool {
        if self.return_lead
            && !game.animal_drops(
                self.position,
                &[Stack::loose(Item::by_name("lead").unwrap(), 1)],
                0,
            )
        {
            return false;
        }
        self.holder = None;
        self.return_lead = false;
        self.sound(game, sound);
        true
    }

    pub(super) fn follow_lead(&mut self, game: &Game, players: &HashMap<Uuid, Slot>) {
        let Some(id) = self.holder else { return };
        let Some(p) = players
            .values()
            .find(|p| p.actor == id && p.active && !p.dead && p.mode != GameMode::Spectator)
        else {
            self.release_lead(game, "lead.break");
            return;
        };
        let [x, y, z] = self.position;
        let [a, b, c] = p.pose.feet();
        let distance = (a - x).hypot(c - z).hypot(b - y);
        if distance > 10. {
            self.release_lead(game, "lead.break");
        } else {
            self.life.target = (distance > 2.).then_some([a, b, c]);
        }
    }
    pub(super) fn interact(&mut self, game: &Game, player: &mut Slot, id: u32) {
        let Some(action) = self.action(player) else {
            return;
        };
        let consume = |p: &mut Slot| {
            if p.finite() {
                Arc::make_mut(&mut p.inventory).consume_held();
                p.inventory_dirty = true;
            }
        };
        match action {
            Action::Lead => {
                self.holder = Some(player.actor);
                self.return_lead = player.finite();
                consume(player);
                self.sound(game, "lead.leash");
            }
            Action::Release => {
                if !self.release_lead(game, "lead.unleash") {
                    return;
                }
            }
            Action::Mount => return self.mount(game, player, id),
            Action::ToggleGrowth => {
                self.traits.paused = !self.traits.paused;
                self.life.feeds = self.life.feeds.wrapping_add(1);
                consume(player);
                self.sound(game, "eat");
            }
            Action::Ignite => {
                self.traits.ignited = true;
                self.fuse = 1;
                game.emit(self.position, super::Kind::Sound("fuse"), -1);
                if player.finite() {
                    player.wear_tool(game, false);
                }
            }
            Action::Feed => {
                if !self.feed(&game.terrain) {
                    return;
                }
                consume(player);
                self.sound(game, "eat");
            }
            Action::Dye(color) => {
                self.color = color;
                consume(player);
            }
            Action::Saddle => {
                self.saddled = true;
                consume(player);
                self.sound(game, "saddle");
            }
            Action::Unsaddle => {
                let saddle = Item::by_name("saddle").unwrap();
                let mut inv = (*player.inventory).clone();
                if matches!(inv.apply_command(Change::Give(saddle, 1)), Ok((_, 1))) {
                    player.inventory = Arc::new(inv);
                    player.inventory_dirty = true;
                } else if !game.animal_drops(self.position, &[Stack::loose(saddle, 1)], 0) {
                    return;
                }
                self.saddled = false;
                self.sound(game, "unsaddle");
            }
            Action::Milk => {
                let milk = Item::by_name("milk_bucket").unwrap();
                let mut inv = (*player.inventory).clone();
                let ok = if player.finite() {
                    inv.eat(Some(milk))
                } else {
                    matches!(inv.apply_command(Change::Give(milk, 1)), Ok((_, 1)))
                };
                if !ok {
                    return;
                }
                player.inventory = Arc::new(inv);
                player.inventory_dirty = true;
                self.sound(game, "milk");
            }
            Action::Shear => {
                if !game.animal_drops(self.position, &[self.wool(1 + roll(3) as u8)], 0) {
                    return;
                }
                self.sheared = true;
                self.sound(game, "shear");
                if player.finite() {
                    player.wear_tool(game, false);
                }
            }
        }
        player.swings = player.swings.wrapping_add(1);
        player.eating = None;
    }
}

impl Game {
    // Return paid leads before the normal logout profile snapshot. Vehicles
    // and holders are runtime IDs and must never survive a reconnect.
    pub(in crate::bedrock) fn detach_animals(&self, uuid: Uuid) {
        let mut players = self.players.lock().unwrap();
        let Some(p) = players.get_mut(&uuid) else {
            return;
        };
        let mut animals = self.animals.actors.lock().unwrap();
        for a in animals.values_mut() {
            if a.seat.rider == Some((uuid, p.actor)) {
                a.seat = Default::default();
                p.movement.vehicle = None;
            }
            if a.holder == Some(p.actor) {
                if a.return_lead {
                    let mut inventory = (*p.inventory).clone();
                    if matches!(
                        inventory.apply_command(Change::Give(Item::by_name("lead").unwrap(), 1)),
                        Ok((_, 1))
                    ) {
                        p.inventory = Arc::new(inventory);
                        a.return_lead = false;
                    }
                }
                a.release_lead(self, "lead.unleash");
            }
        }
    }
}
