//! PlayerDeathEvent's default outcome and DeathPacketHandler.
use super::{
    commands::{argument, by_prefix},
    player,
    vitals::Cause,
    wire::{Packet, Reader},
    world::EYE_HEIGHT,
    Game, Pos, Session, Slot,
};
use anyhow::{ensure, Result};

// PlayerDeathEvent::deriveMessage. Keep only the attacker name so that
// disconnects before the next session tick cannot change the message.
#[derive(Clone, Default)]
pub(super) enum Reason {
    #[default]
    Generic,
    Player(String),
    Void,
    Fall,
    LongFall,
    Fire,
    Lava,
    Explosion,
    Magic,
}

impl Reason {
    pub(super) fn lethal(cause: Cause, damage: f32) -> Self {
        match cause {
            Cause::Fall if damage > 2. => Self::LongFall,
            Cause::Fall => Self::Fall,
            Cause::Lava => Self::Lava,
            Cause::Explosion => Self::Explosion,
            Cause::FireTick => Self::Fire,
            Cause::Magic => Self::Magic,
            Cause::Void => Self::Void,
            Cause::Melee | Cause::Projectile | Cause::Other => Self::Generic,
        }
    }

    fn key(&self) -> &'static str {
        match self {
            Self::Generic => "death.attack.generic",
            Self::Player(_) => "death.attack.player",
            Self::Void => "death.attack.outOfWorld",
            Self::Fall => "death.attack.fall",
            Self::LongFall => "death.fell.accident.generic",
            Self::Lava => "death.attack.lava",
            Self::Explosion => "death.attack.explosion",
            Self::Fire => "death.attack.inFire",
            Self::Magic => "death.attack.magic",
        }
    }

    fn write(&self, name: &str, packet: &mut Packet) {
        packet.string(self.key());
        packet.uint(if matches!(self, Self::Player(_)) {
            2
        } else {
            1
        });
        packet.string(name);
        if let Self::Player(attacker) = self {
            packet.string(attacker);
        }
    }

    fn chat(&self, name: &str) -> Packet {
        let mut packet = Packet::new(9);
        packet.raw(&[1, 2, 2]); // translate, parameterized message, translation
        self.write(name, &mut packet);
        packet.raw(&[0; 4]); // queue, XUID, platform chat ID, optional filtered text
        packet
    }
}

pub(super) fn animation(actor: u32, dead: bool) -> Packet {
    let mut p = Packet::new(0x1b);
    p.uint(actor);
    p.raw(&[if dead { 3 } else { 18 }, 0, 0]);
    p
}

fn respawn(actor: u32, [x, y, z]: Pos, state: u8) -> Packet {
    let mut p = Packet::new(0x2d);
    p.float(x as f32);
    p.float(y as f32 + EYE_HEIGHT);
    p.float(z as f32);
    p.raw(&[state]);
    p.uint(actor);
    p
}

impl Game {
    fn spawn_for(&self, slot: &Slot) -> Pos {
        slot.spawn
            .unwrap_or_else(|| self.terrain.environment.lock().unwrap().spawn)
    }

    pub(super) fn respawn_pose(&self, slot: &Slot) -> super::Pose {
        let mut pose = self.terrain.safe_spawn(self.spawn_for(slot));
        pose.rotation = slot.pose.rotation;
        pose
    }

    pub(super) fn kill(&self, sender: Option<&str>, args: &str) -> Result<String, &'static str> {
        let name = match argument(args) {
            None if args.is_empty() => sender,
            Some(("@s", "")) => sender,
            Some((name, "")) => Some(name),
            _ => None,
        }
        .ok_or("Usage: /kill [player]")?;
        let mut players = self.players.lock().unwrap();
        let target = by_prefix(players.values(), name).ok_or("Player not found")?;
        if sender.is_some_and(|s| !s.eq_ignore_ascii_case(&target.player.name) && !self.is_op(s)) {
            return Err("You do not have permission to use this command");
        }
        let uuid = target.player.uuid;
        let slot = players.get_mut(&uuid).unwrap();
        if slot.dead {
            return Err("Player already dead");
        }
        slot.damage.reason = Reason::Generic;
        self.die(slot)?;
        Ok(format!("Killed {}", slot.player.name))
    }
    pub(super) fn die(&self, slot: &mut Slot) -> Result<(), &'static str> {
        self.drop_inventory(slot)?;
        slot.last_death = Some(slot.pose.block());
        slot.vitals.health = 0.0;
        slot.vitals.fire_ticks = 0;
        slot.submerged_ticks = 0;
        slot.clear_effects(None);
        slot.xp.level = 0;
        slot.xp.progress = 0.0;
        slot.dead = true;
        slot.movement = Default::default();
        slot.cancel_mining();
        slot.eating = None;
        slot.inventory_dirty = true;
        let name = &slot.player.name;
        let reason = &slot.damage.reason;
        if let Reason::Player(attacker) = reason {
            println!("{name} was slain by {attacker}");
        } else {
            println!("{name} died ({})", reason.key());
        }
        let _ = self.messages.send(reason.chat(name));
        Ok(())
    }
}

impl Session<'_> {
    pub(super) fn sync_death(&mut self, slot: &Slot, output: &mut Vec<Packet>) {
        if self.death_screen == slot.dead {
            return;
        }
        self.death_screen = slot.dead;
        output.push(animation(self.actor, slot.dead));
        if slot.dead {
            output.push(player::attributes(self.actor, slot.vitals, slot.xp));
            output.push(respawn(self.actor, self.game.spawn_for(slot), 0));
            let mut info = Packet::new(0xbd);
            slot.damage.reason.write(&slot.player.name, &mut info);
            output.push(info);
        } else {
            output.extend(player::initial(
                self.actor,
                &slot.mode,
                self.operator(),
                slot.movement.creative_flight,
                slot.xp,
                slot.vitals,
            ));
        }
    }

    pub(super) fn death_input(
        &mut self,
        id: u32,
        r: &mut Reader<'_>,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        if !self.death_screen {
            return Ok(());
        }
        match id {
            0x2d => {
                for _ in 0..3 {
                    r.float()?;
                }
                let state = r.byte()?;
                let actor = r.uint()?;
                ensure!(actor == self.actor || actor == 0, "wrong actor");
                r.end()?;
                if state == 2 {
                    let players = self.game.players.lock().unwrap();
                    let slot = &players[&self.player.as_ref().unwrap().uuid];
                    if slot.dead {
                        out.push(respawn(self.actor, self.game.spawn_for(slot), 1));
                    }
                }
            }
            0x24 => {
                ensure!(r.uint()? == self.actor, "wrong actor");
                if r.int()? != 7 {
                    return Ok(());
                }
                for _ in 0..7 {
                    r.int()?;
                }
                r.end()?;
                let player = self.player.as_ref().unwrap();
                if self.game.settings.hardcore {
                    self.game.hardcore_ban(&player.name)?;
                    let _ = self.game.targeted(
                        None,
                        "kick",
                        &format!("\"{}\" Died in hardcore mode", player.name),
                    );
                    return Ok(());
                }
                let mut players = self.game.players.lock().unwrap();
                let slot = players.get_mut(&player.uuid).unwrap();
                if slot.dead {
                    slot.teleport(self.game.respawn_pose(slot));
                    slot.dead = false;
                    slot.vitals = Default::default();
                    slot.damage = super::Damage {
                        protection: 60,
                        hits: slot.damage.hits,
                        totems: slot.damage.totems,
                        ..Default::default()
                    };
                    slot.inventory_dirty = true;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use std::{fs, sync::Arc};
    #[test]
    fn translation_keys_use_final_damage_and_upstream_causes() {
        for (cause, damage, key) in [
            (Cause::Fall, 2., "death.attack.fall"),
            (Cause::Fall, 2.01, "death.fell.accident.generic"),
            (Cause::Void, 10., "death.attack.outOfWorld"),
            (Cause::FireTick, 1., "death.attack.inFire"),
            (Cause::Magic, 1., "death.attack.magic"),
            (Cause::Other, 1., "death.attack.generic"),
        ] {
            assert_eq!(Reason::lethal(cause, damage).key(), key);
        }
    }

    #[tokio::test]
    async fn hardcore_respawn_bans_only_the_dead_player() -> Result<()> {
        let mut game = Game::new(&Settings::parse("xbox-auth=off\nhardcore=on").unwrap())?;
        let dir = std::env::temp_dir().join(format!("axolotl-bans-{}", getrandom::u64().unwrap()));
        fs::create_dir(&dir)?;
        let path = dir.join("banned-players.txt");
        fs::write(&path, "prior")?;
        *game.access.get_mut().unwrap() = super::super::access::Access::open(&dir, &game.settings)?;
        let player = Arc::new(super::super::Player {
            name: "Player One".into(),
            uuid: uuid::Uuid::nil(),
            skin: vec![],
            xuid: String::new(),
        });
        let ip = "127.0.0.1".parse()?;
        let mut session = Session::new(&game, ip, None);
        session.actor = game.reserve(&player, ip, session.inbox.clone())?;
        session.player = Some(player.clone());
        session.phase = super::super::Phase::Playing;
        game.players
            .lock()
            .unwrap()
            .get_mut(&player.uuid)
            .unwrap()
            .active = true;
        assert_eq!(
            game.targeted(None, "kill", "\"Player One\""),
            "Killed Player One"
        );
        session.tick();
        let mut action = Packet::new(0x24);
        action.uint(session.actor);
        action.int(7);
        action.raw(&[0; 7]);
        session
            .receive(&super::super::wire::encode(&[action])?)
            .await?;
        assert_eq!(session.take_final().unwrap().0[0], 5);
        drop(session);
        let saved = fs::read_to_string(&path)?;
        assert!(saved.starts_with("prior\nplayer one|"));
        assert!(saved.ends_with("|Server|Forever|Died in hardcore mode\n"));
        assert!(game.reserve(&player, ip, Default::default()).is_err());
        fs::remove_file(path)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}
