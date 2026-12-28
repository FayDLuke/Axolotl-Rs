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
    fn command(&self, sender: &str, line: &str) -> Option<Packet> {
        let (cmd, args) = line.split_once(' ').unwrap_or((line, ""));
        let result = match cmd.to_ascii_lowercase().as_str() {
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
        Some(raw(&result))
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
    fn invalid_command_origin() {
        let mut p = Packet::default();
        p.string("/list");
        p.string("dedicatedserver");
        assert!(request(&mut Reader(&p.0)).is_err());
    }
}
