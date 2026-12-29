//! Player::chat. Names and permissions come from the authenticated session.
use super::{
    wire::{Packet, Reader},
    Game,
};
use crate::network::ENGINE;
use anyhow::{ensure, Result};

pub fn raw(message: &str) -> Packet {
    let mut p = Packet::new(9);
    p.raw(&[0, 0, 0]); // untranslated, message only, raw
    p.string(message);
    p.raw(&[0, 0, 0]); // XUID, platform chat ID, optional filtered message
    p
}

fn text<'a>(r: &mut Reader<'a>) -> Result<&'a str> {
    ensure!(r.take(3)? == [0, 1, 1], "expected client chat");
    r.string()?; // claimed sender is never authoritative
    let message = r.string()?;
    r.string()?;
    r.string()?;
    match r.byte()? {
        0 => {}
        1 => {
            r.string()?;
        }
        _ => anyhow::bail!("invalid filtered message flag"),
    }
    r.end()?;
    Ok(message)
}
fn request<'a>(r: &mut Reader<'a>) -> Result<&'a str> {
    let command = r.string()?;
    ensure!(
        command.starts_with('/') && r.string()? == "player",
        "invalid command origin"
    );
    r.take(16)?;
    r.string()?;
    r.take(8)?;
    ensure!(r.byte()? == 0, "internal command");
    r.string()?;
    r.end()?;
    Ok(command)
}

pub fn list(names: &[String], maximum: i64) -> String {
    format!(
        "There are {}/{maximum} players online: {}",
        names.len(),
        names.join(", ")
    )
}

impl Game {
    pub fn gamemode(&self, sender: Option<&str>, args: &str) -> String {
        if sender.is_some_and(|s| !self.operators.contains(&s.to_ascii_lowercase())) {
            return "You do not have permission to use this command".into();
        }
        let mut parts = args.trim().splitn(2, char::is_whitespace);
        let Some(mode) = crate::config::GameMode::parse(parts.next().unwrap_or_default()) else {
            return "Usage: /gamemode <mode> [player]".into();
        };
        let Some(name) = parts.next().map(|s| s.trim().trim_matches('"')).or(sender) else {
            return "Specify a player".into();
        };
        let mut players = self.players.lock().unwrap();
        let Some(target) = players
            .values_mut()
            .find(|p| p.active && p.player.name.eq_ignore_ascii_case(name))
        else {
            return "Player not found".into();
        };
        if target.mode == mode {
            return format!("{} is already in {mode:?} mode", target.player.name);
        }
        target.mode = mode;
        target.mining = None;
        format!("Set {}'s game mode to {mode:?}", target.player.name)
    }
    fn command(&self, sender: &str, line: &str) -> Option<Packet> {
        let (cmd, args) = line.split_once(' ').unwrap_or((line, ""));
        let result = match cmd.to_ascii_lowercase().as_str() {
            cmd if super::targeted(cmd) => self.targeted(Some(sender), cmd, args),
            "status" if self.operators.contains(&sender.to_ascii_lowercase()) => self.status(),
            "list" => list(&self.names(), self.settings.max_players),
            "version" | "ver" | "about" => format!(
                "Axolotl-RS {} targeting {ENGINE}",
                env!("CARGO_PKG_VERSION")
            ),
            "me" if !args.trim().is_empty() => {
                self.announce(format!("* {sender} {args}"));
                return None;
            }
            "say"
                if self.operators.contains(&sender.to_ascii_lowercase())
                    && !args.trim().is_empty() =>
            {
                self.announce(format!("[{sender}] {args}"));
                return None;
            }
            _ => "Unknown command".to_owned(),
        };
        (!result.is_empty()).then(|| raw(&result))
    }
    pub fn chat(
        &self,
        sender: &str,
        id: u32,
        r: &mut Reader<'_>,
        remaining: &mut usize,
        out: &mut Vec<Packet>,
    ) -> Result<()> {
        let message = if id == 9 { text(r)? } else { request(r)? };
        if message.len() > *remaining * 2049 {
            return Ok(());
        }
        for line in message.lines() {
            if *remaining == 0 {
                break;
            }
            if line.trim().is_empty()
                || line.len() > 2048
                || line.chars().count() > 512
                || line.chars().any(char::is_control)
            {
                continue;
            }
            *remaining -= 1;
            if let Some(command) = line.strip_prefix('/').or_else(|| line.strip_prefix("./")) {
                out.extend(self.command(sender, command))
            } else {
                self.announce(format!("<{sender}> {line}"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    #[test]
    fn chat_uses_session_name_and_respects_tick_limit() -> Result<()> {
        let mut game = Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
        game.operators.clear();
        let mut listener = game.messages.subscribe();
        let mut chat = Packet::default();
        chat.raw(&[0, 1, 1]);
        chat.string("Admin");
        chat.string("hi\n/say ignored\nlast");
        chat.raw(&[0, 0, 0]);
        let mut replies = Vec::new();
        game.chat("Tester", 9, &mut Reader(&chat.0), &mut 2, &mut replies)?;
        assert_eq!(listener.try_recv()?, "<Tester> hi");
        assert!(listener.try_recv().is_err());
        assert_eq!(replies[0].0, raw("Unknown command").0);
        Ok(())
    }
    #[test]
    fn gamemode_requires_operator_and_exact_active_target() -> Result<()> {
        let mut game = Game::new(&Settings::parse("").unwrap())?;
        game.operators.clear();
        let player = std::sync::Arc::new(super::super::Player {
            uuid: uuid::Uuid::nil(),
            name: "Test User".into(),
            xuid: String::new(),
            skin: vec![],
        });
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        assert_eq!(
            game.gamemode(None, "creative Test User"),
            "Player not found"
        );
        game.players
            .lock()
            .unwrap()
            .get_mut(&player.uuid)
            .unwrap()
            .active = true;
        assert!(game
            .gamemode(Some("Test User"), "creative")
            .contains("permission"));
        assert_eq!(game.gamemode(None, "creative Test"), "Player not found");
        game.operators.insert("test user".into());
        assert!(game.gamemode(Some("Test User"), "1").starts_with("Set"));
        assert!(game
            .gamemode(None, "view \"TEST USER\"")
            .contains("Spectator"));
        assert!(game.gamemode(None, "unknown Test User").contains("Usage"));
        Ok(())
    }
    #[test]
    fn invalid_command_origin() {
        let mut p = Packet::default();
        p.string("/list");
        p.string("dedicatedserver");
        assert!(request(&mut Reader(&p.0)).is_err());
    }
}
