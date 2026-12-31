//! Targeted commands use a bounded mailbox for the destination session.
// Keep the final packet separate so a full chat queue cannot block a kick.
use super::{catalog, chat, disconnect, wire::Packet, Game, Slot};
use std::{collections::VecDeque, sync::atomic::Ordering};

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) replace: Option<tokio::sync::watch::Sender<()>>,
    messages: VecDeque<Packet>,
    pub(super) feedback: VecDeque<(usize, axolotl_sdk::Action)>,
    closing: bool,
    last: Option<Packet>,
}
impl Inbox {
    pub fn drain(&mut self, output: &mut Vec<Packet>) {
        output.extend(self.messages.drain(..self.messages.len().min(16)));
    }
    pub fn take_final(&mut self) -> Option<Packet> {
        self.last.take()
    }
    pub(super) fn deliver(&mut self, packet: Packet, close: bool) -> Result<(), &'static str> {
        if self.closing {
            return Err("Player disconnected");
        }
        if close {
            self.last = Some(packet);
            self.closing = true;
        } else if self.messages.len() >= 64 {
            return Err("Player message queue full");
        } else {
            self.messages.push_back(packet);
        }
        Ok(())
    }
}

pub(super) fn argument(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let (arg, rest) = if let Some(quoted) = line.strip_prefix('"') {
        let (arg, rest) = quoted.split_once('"')?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (arg, rest)
    } else {
        line.split_once(char::is_whitespace).unwrap_or((line, ""))
    };
    (!arg.is_empty()).then_some((arg, rest.trim_start()))
}

fn title(args: &str) -> Option<Packet> {
    let (action, text) = argument(args)?;
    let mut times = [0; 3];
    let (kind, text) = match action {
        "clear" => (0, ""),
        "reset" => (1, ""),
        "title" if !text.is_empty() => (2, text),
        "subtitle" if !text.is_empty() => (3, text),
        "actionbar" if !text.is_empty() => (4, text),
        "times" => {
            let mut args = text.split_whitespace();
            for time in &mut times {
                *time = args.next()?.parse().ok()?;
                if *time < 0 {
                    return None;
                }
            }
            if args.next().is_some() {
                return None;
            }
            (5, "")
        }
        _ => return None,
    };
    let mut packet = Packet::new(0x58);
    packet.int(kind);
    packet.string(text);
    for time in times {
        packet.int(time)
    }
    packet.raw(&[0; 3]);
    Some(packet)
}
fn transfer(args: &str) -> Option<Packet> {
    let mut args = args.split_whitespace();
    let address = args.next()?;
    let port = args.next().unwrap_or("19132").parse::<u16>().ok()?;
    if port == 0 || address.len() > 255 || args.next().is_some() {
        return None;
    }
    let mut packet = Packet::new(0x55);
    packet.string(address);
    packet.raw(&port.to_le_bytes());
    packet.raw(&[0; 3]);
    Some(packet)
}

// Match Server::getPlayerByPrefix, breaking equal length ties by join order.
pub(super) fn by_prefix<'a>(
    slots: impl Iterator<Item = &'a Slot>,
    prefix: &str,
) -> Option<&'a Slot> {
    let prefix = prefix.to_ascii_lowercase();
    slots
        .filter(|p| p.active && p.player.name.to_ascii_lowercase().starts_with(&prefix))
        .min_by_key(|p| (p.player.name.len(), p.actor))
}

impl Game {
    fn destination(&self, prefix: &str) -> Option<Slot> {
        by_prefix(self.players.lock().unwrap().values(), prefix).cloned()
    }
    pub fn targeted(&self, sender: Option<&str>, cmd: &str, args: &str) -> String {
        let _span = self.timings.measure("command");
        self.dispatch(sender, cmd, args.trim())
            .unwrap_or_else(str::to_owned)
    }
    fn dispatch(
        &self,
        sender: Option<&str>,
        cmd: &str,
        args: &str,
    ) -> Result<String, &'static str> {
        if args.len() > 2048 || args.chars().any(char::is_control) {
            return Err("Invalid command arguments");
        }
        let command = catalog::lookup(cmd).ok_or("Unknown command")?;
        let op = sender.is_none_or(|s| self.is_op(s));
        if !command.permitted(op, sender.is_none()) {
            return Err("You do not have permission to use this command");
        }
        let cmd = command.name;
        match cmd {
            "timings" | "gc" | "dumpmemory" => return self.diagnostic(cmd, args),
            "help" => return Ok(catalog::help(args, op, sender.is_none())),
            "status" => return Ok(self.status()),
            "list" => return Ok(chat::list(&self.names(), self.settings.max_players)),
            "version" => {
                return Ok(format!(
                    "Axolotl-RS {} targeting {}",
                    env!("CARGO_PKG_VERSION"),
                    crate::network::ENGINE
                ))
            }
            "seed" => {
                return Ok(format!(
                    "Seed: {}",
                    self.terrain.environment.lock().unwrap().seed
                ))
            }
            "effect" => return self.effect(sender, args),
            "summon" => return self.summon(sender, args),
            "particle" => return self.particle(sender, args),
            "plugins" => {
                let names = self.plugin_names.read().unwrap();
                return Ok(format!("Plugins ({}): {}", names.len(), names.join(", ")));
            }
            "say" | "me" => {
                if args.is_empty() {
                    return Err("Specify a message");
                }
                self.announce(if cmd == "say" {
                    format!("[{}] {args}", sender.unwrap_or("Server"))
                } else {
                    format!("* {} {args}", sender.unwrap_or("CONSOLE"))
                });
                return Ok(String::new());
            }
            "save-all" => {
                return self
                    .save()
                    .map(|count| format!("Saved {count} changed chunks"))
                    .map_err(|e| {
                        eprintln!("World save failed: {e:#}");
                        "World save failed"
                    });
            }
            "save-on" | "save-off" => {
                let enable = cmd == "save-on";
                self.autosave.store(enable, Ordering::Relaxed);
                return Ok(format!("World autosave enabled: {enable}"));
            }
            "stop" => {
                self.stop_requested.store(true, Ordering::Relaxed);
                return Ok("Stopping server".into());
            }
            "kill" => return self.kill(sender, args),
            "gamemode" => return Ok(self.gamemode(sender, args)),
            "xp" => return self.xp(sender, args),
            _ => {}
        }
        if super::access::handles(cmd) {
            return self.access_command(sender, cmd, args);
        }
        if matches!(cmd, "setworldspawn" | "spawnpoint") {
            return self.spawn_command(sender, cmd, args);
        }
        if cmd == "tp" {
            return self.teleport(sender, args);
        }
        if cmd == "time" {
            return self.terrain.environment.lock().unwrap().time_command(args);
        }
        if cmd == "difficulty" {
            return self
                .terrain
                .environment
                .lock()
                .unwrap()
                .set_difficulty(args, self.settings.hardcore);
        }
        if matches!(cmd, "give" | "clear" | "enchant") {
            let (name, items) = match argument(args) {
                Some(("@s", items)) => (sender.ok_or("Specify a player")?, items),
                Some(target) => target,
                None if args.is_empty() && cmd == "clear" => {
                    (sender.ok_or("Specify a player")?, "")
                }
                None => return Err("Specify a player"),
            };
            if !op && sender.is_none_or(|s| !s.eq_ignore_ascii_case(name)) {
                return Err("You do not have permission to use this command");
            }
            let change = super::inventory::Change::parse(cmd, items)?;
            let mut players = self.players.lock().unwrap();
            let slot = players
                .values_mut()
                .find(|s| s.active && s.player.name.eq_ignore_ascii_case(name))
                .ok_or("Player not found")?;
            let mut inventory = (*slot.inventory).clone();
            let mutates = change.mutates();
            let (action, count) = inventory.apply_command(change)?;
            if mutates && count > 0 {
                slot.inventory = std::sync::Arc::new(inventory);
                slot.inventory_dirty = true;
            }
            return Ok(format!("{action} {count} items ({})", slot.player.name));
        }
        if cmd == "transferserver" {
            let sender = sender.ok_or("This command requires a player")?;
            let packet = transfer(args).ok_or("Usage: /transferserver <address> [port]")?;
            let slot = self.destination(sender).ok_or("Player not found")?;
            slot.inbox.lock().unwrap().deliver(packet, true)?;
            return Ok(String::new());
        }
        let (name, rest) = argument(args).ok_or("Specify a player")?;
        let slot = self.destination(name).ok_or("Player not found")?;
        let name = &slot.player.name;
        let (packet, close, result) = match cmd {
            "tell" => {
                if rest.is_empty() {
                    return Err("Usage: /tell <player> <message>");
                }
                if sender.is_some_and(|s| s.eq_ignore_ascii_case(name)) {
                    return Err("Cannot send a message to yourself");
                }
                let from = sender.unwrap_or("CONSOLE");
                (
                    chat::raw(&format!("§7§o{from} whispers to you: {rest}")),
                    false,
                    format!("§7§oYou whisper to {name}: {rest}"),
                )
            }
            "title" => (
                title(rest).ok_or(
                    "Usage: /title <player> <clear|reset|title|subtitle|actionbar|times> [value]",
                )?,
                false,
                format!("Title sent to {name}"),
            ),
            "kick" => {
                let message = if rest.is_empty() {
                    "Kicked by an operator".to_owned()
                } else {
                    format!("Kicked by an operator: {rest}")
                };
                (disconnect(&message), true, format!("Kicked {name}"))
            }
            _ => return Err("Unknown command"),
        };
        slot.inbox.lock().unwrap().deliver(packet, close)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bedrock::wire::Reader, config::Settings};
    #[test]
    fn title_and_transfer_packets() -> anyhow::Result<()> {
        for (kind, action) in [
            "clear",
            "reset",
            "title hi",
            "subtitle hi",
            "actionbar hi",
            "times 4 40 8",
        ]
        .iter()
        .enumerate()
        {
            let p = title(action).unwrap();
            let mut r = Reader(&p.0);
            assert_eq!(r.uint()?, 0x58);
            assert_eq!(r.int()?, kind as i32);
            assert_eq!(r.string()?, if (2..=4).contains(&kind) { "hi" } else { "" });
            assert_eq!(
                [r.int()?, r.int()?, r.int()?],
                if kind == 5 { [4, 40, 8] } else { [0; 3] }
            );
            assert_eq!(r.take(3)?, [0; 3]);
            r.end()?;
        }
        for bad in ["title", "times 1 3", "times 5 -1 0", "message x"] {
            assert!(title(bad).is_none())
        }
        for bad in ["", "test 0", "test 65536", "test 12 13"] {
            assert!(transfer(bad).is_none())
        }
        assert_eq!(
            transfer("host").unwrap().0,
            b"\x55\x04host\xbc\x4a\x00\x00\x00"
        );
        Ok(())
    }

    #[test]
    fn operator_transfer_is_self_only() -> anyhow::Result<()> {
        use super::super::Player;
        let mut game = Game::new(&Settings::parse("").unwrap())?;
        let player = std::sync::Arc::new(Player {
            name: "Player One".into(),
            skin: vec![],
            uuid: uuid::Uuid::nil(),
            xuid: String::new(),
        });
        game.access.get_mut().unwrap().operators.clear();
        game.reserve(&player, "127.0.0.1".parse()?, Default::default())?;
        game.players
            .lock()
            .unwrap()
            .get_mut(&player.uuid)
            .unwrap()
            .active = true;
        assert!(game.dispatch(None, "transferserver", "host").is_err());
        assert!(game
            .dispatch(Some("Player One"), "transferserver", "host")
            .is_err());
        game.access
            .get_mut()
            .unwrap()
            .operators
            .insert("player one".into());
        assert!(game
            .dispatch(Some("Player One"), "transferserver", "host 25565")
            .is_ok());
        let player = game.destination("player").unwrap();
        let mut inbox = player.inbox.lock().unwrap();
        assert_eq!(
            inbox.take_final().unwrap().0,
            b"\x55\x04host\xdd\x63\x00\x00\x00"
        );
        assert!(inbox.take_final().is_none());
        assert!(inbox.deliver(chat::raw("late"), false).is_err());
        Ok(())
    }

    #[test]
    fn kick_bypasses_full_message_queue() {
        let mut inbox = Inbox::default();
        for _ in 0..64 {
            inbox.deliver(chat::raw("test"), false).unwrap()
        }
        assert!(inbox.deliver(chat::raw("overflow"), false).is_err());
        inbox.deliver(disconnect("done"), true).unwrap();
        assert_eq!(inbox.take_final().unwrap().0, disconnect("done").0);
    }
}
