//! PlayerDeathEvent's default outcome and DeathPacketHandler.
use super::{
    commands::{argument, by_prefix},
    player,
    wire::{Packet, Reader},
    world::EYE_HEIGHT,
    Game, Pos, Session, Slot,
};
use anyhow::{ensure, Result};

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

    fn hardcore_ban(&self, name: &str) -> Result<()> {
        let mut names = self.banned.lock().unwrap();
        let name = name.to_ascii_lowercase();
        if names.contains(&name) {
            return Ok(());
        }
        let mut file = match std::fs::read(&self.ban_path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        if !file.is_empty() && !file.ends_with(b"\n") {
            file.push(b'\n');
        }
        let now = time::OffsetDateTime::now_utc();
        let stamp = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} +0000",
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second()
        );
        file.extend_from_slice(
            format!("{name}|{stamp}|Server|Forever|Died in hardcore mode\n").as_bytes(),
        );
        super::atomic_write(&self.ban_path, &file, self.ban_path.exists())?;
        names.insert(name);
        Ok(())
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
        if sender.is_some_and(|s| {
            !s.eq_ignore_ascii_case(&target.player.name)
                && !self.operators.contains(&s.to_ascii_lowercase())
        }) {
            return Err("You do not have permission to use this command");
        }
        let uuid = target.player.uuid;
        let slot = players.get_mut(&uuid).unwrap();
        if slot.dead {
            return Err("Player already dead");
        }
        self.drop_inventory(slot)?;
        slot.dead = true;
        slot.mining = None;
        slot.inventory_dirty = true;
        let name = slot.player.name.clone();
        drop(players);
        self.announce(format!("{name} died"));
        Ok(format!("Killed {name}"))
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
            output.push(player::attributes(self.actor, 0.0));
            output.push(respawn(self.actor, self.game.spawn_for(slot), 0));
            let mut info = Packet::new(0xbd);
            info.string("death.attack.generic");
            info.uint(1);
            info.string(&slot.player.name);
            output.push(info);
        } else {
            output.extend(player::initial(self.actor, &slot.mode, self.operator()));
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
    #[tokio::test]
    async fn hardcore_respawn_bans_only_the_dead_player() -> Result<()> {
        let mut game = Game::new(&Settings::parse("xbox-auth=off\nhardcore=on").unwrap())?;
        game.ban_path =
            std::env::temp_dir().join(format!("axolotl-bans-{}", getrandom::u64().unwrap()));
        fs::write(&game.ban_path, "prior")?;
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
        let saved = fs::read_to_string(&game.ban_path)?;
        assert!(saved.starts_with("prior\nplayer one|"));
        assert!(saved.ends_with("|Server|Forever|Died in hardcore mode\n"));
        assert!(game.reserve(&player, ip, Default::default()).is_err());
        fs::remove_file(game.ban_path)?;
        Ok(())
    }
}
