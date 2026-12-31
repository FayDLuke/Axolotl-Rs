//! VanillaCommand labels, permission-filtered help and protocol 2259 command hints.
use super::wire::Packet;
use std::fmt::Write;

pub(super) struct Command {
    pub name: &'static str,
    aliases: &'static [&'static str],
    usage: &'static str,
    description: &'static str,
    public: bool,
}

impl Command {
    pub fn permitted(&self, op: bool, console: bool) -> bool {
        self.public || console || (op && self.name != "dumpmemory")
    }
}
macro_rules! command {
    ($name:literal, $usage:literal, $description:literal, $public:literal $(, $alias:literal)*)=>{
        Command { name:$name,aliases:&[$($alias),*],usage:concat!("/",$name,$usage),description:$description,public:$public }
    }
}
const COMMANDS: &[Command] = &[
    command!("ban", " <player> [reason]", "Ban a player", false),
    command!(
        "ban-ip",
        " <address|player> [reason]",
        "Ban an IP address",
        false
    ),
    command!("banlist", " [players|ips]", "List active bans", false),
    command!(
        "clear",
        " [player] [item] [count]",
        "Clear inventory items",
        true
    ),
    command!(
        "defaultgamemode",
        " <mode>",
        "Set the default game mode",
        false
    ),
    command!("deop", " <player>", "Remove operator privileges", false),
    command!("dumpmemory", " [path]", "Save memory statistics", false),
    command!(
        "effect",
        " <player> <effect|clear> [seconds|infinite] [amplifier] [hideParticles]",
        "Manage status effects",
        false
    ),
    command!(
        "difficulty",
        " <difficulty>",
        "Set the world difficulty",
        false
    ),
    command!(
        "enchant",
        " <player> <enchantment> [level]",
        "Enchant the held item",
        false
    ),
    command!(
        "gamemode",
        " <mode> [player]",
        "Change a player's game mode",
        false
    ),
    command!("gc", "", "Compact world edits", false),
    command!(
        "give",
        " <player> <item> [count]",
        "Give items to a player",
        false
    ),
    command!(
        "help",
        " [command|page]",
        "Show available commands",
        true,
        "?"
    ),
    command!("kick", " <player> [reason]", "Disconnect a player", false),
    command!(
        "kill",
        " [player]",
        "Kill yourself or a player",
        true,
        "suicide"
    ),
    command!("list", "", "List online players", false),
    command!("me", " <action>", "Broadcast an action", true),
    command!("op", " <player>", "Grant operator privileges", false),
    command!("pardon", " <player>", "Remove a player ban", false, "unban"),
    command!(
        "pardon-ip",
        " <address>",
        "Remove an IP ban",
        false,
        "unban-ip"
    ),
    command!(
        "particle",
        " <name> <x y z> <dx dy dz> [count] [data]",
        "Spawn particles",
        false
    ),
    command!("plugins", "", "List loaded plugins", false, "pl"),
    command!("save-all", "", "Save players and world changes", false),
    command!("save-off", "", "Disable automatic saving", false),
    command!("save-on", "", "Enable automatic saving", false),
    command!("say", " <message>", "Broadcast a server message", false),
    command!(
        "summon",
        " <cow|sheep|pig> [x y z]",
        "Summon a passive animal",
        false
    ),
    command!("seed", "", "Show the world seed", false),
    command!("setworldspawn", " [x y z]", "Set the world spawn", false),
    command!(
        "spawnpoint",
        " [player] [x y z]",
        "Set a player's spawn point",
        false
    ),
    command!("status", "", "Show server status", false),
    command!("stop", "", "Save and stop the server", false),
    command!(
        "tell",
        " <player> <message>",
        "Send a private message",
        true,
        "w",
        "msg"
    ),
    command!(
        "time",
        " <query|start|stop|set|add> [value]",
        "Manage world time",
        false
    ),
    command!(
        "timings",
        " <on|off|reset|report|merged>",
        "Record server timings",
        false
    ),
    command!(
        "title",
        " <player> <action> [text]",
        "Display a title",
        false
    ),
    command!(
        "tp",
        " [player] <destination|x y z [yaw pitch]>",
        "Teleport a player",
        false,
        "teleport"
    ),
    command!(
        "transferserver",
        " <address> [port]",
        "Connect to another server",
        false
    ),
    command!(
        "version",
        "",
        "Show the server version",
        true,
        "ver",
        "about"
    ),
    command!(
        "whitelist",
        " <add|remove|list|on|off|reload> [player]",
        "Manage the whitelist",
        false
    ),
    command!(
        "xp",
        " <amount>[L] [player]",
        "Add XP points or change levels",
        false
    ),
];

pub(super) fn lookup(label: &str) -> Option<&'static Command> {
    COMMANDS
        .iter()
        .find(|c| c.name == label || c.aliases.contains(&label))
}

pub(super) fn help(args: &str, op: bool, console: bool) -> String {
    let input = args.trim_start_matches('/').to_ascii_lowercase();
    let page = if input.is_empty() {
        1
    } else if let Ok(page) = input.parse::<i32>() {
        page.max(1) as usize
    } else {
        let Some(c) = lookup(&input).filter(|c| c.permitted(op, console)) else {
            return "Unknown command".into();
        };
        let mut text = format!("{}\n{}", c.description, c.usage);
        if !c.aliases.is_empty() {
            let _ = write!(text, "\nAliases: {}", c.aliases.join(", "));
        }
        return text;
    };
    let height = if console { COMMANDS.len() } else { 7 };
    let commands: Vec<_> = COMMANDS
        .iter()
        .filter(|c| c.permitted(op, console))
        .collect();
    let pages = commands.len().div_ceil(height);
    let page = page.min(pages);
    let mut text = format!("Help ({page}/{pages})");
    for cmd in commands.iter().skip((page - 1) * height).take(height) {
        let _ = write!(text, "\n/{}: {}", cmd.name, cmd.description);
    }
    text
}

pub(super) fn available(op: bool) -> Packet {
    // Bedrock supplies its own help command. Include the canonical label in
    // each hard enum too, otherwise some clients only suggest its aliases.
    let commands: Vec<_> = COMMANDS
        .iter()
        .filter(|c| c.name != "help" && c.permitted(op, false))
        .collect();
    let enums: Vec<_> = commands.iter().filter(|c| !c.aliases.is_empty()).collect();
    let mut p = Packet::new(0x4c);
    p.uint(enums.iter().map(|c| c.aliases.len() as u32 + 1).sum());
    for c in &enums {
        for alias in c.aliases {
            p.string(alias);
        }
        p.string(c.name);
    }
    p.raw(&[0, 0]); // chained names and postfixes
    p.uint(enums.len() as u32);
    let mut value = 0u32;
    for c in &enums {
        let mut name = format!("{}Aliases", c.name);
        name[..1].make_ascii_uppercase();
        p.string(&name);
        p.uint(c.aliases.len() as u32 + 1);
        for _ in 0..=c.aliases.len() {
            p.raw(&value.to_le_bytes());
            value += 1;
        }
    }
    p.uint(0);
    p.uint(commands.len() as u32);
    let mut alias = 0i32;
    for c in commands {
        p.string(c.name);
        p.string(c.description);
        p.raw(&0u16.to_le_bytes());
        p.string("any");
        if c.aliases.is_empty() {
            p.raw(&(-1i32).to_le_bytes());
        } else {
            p.raw(&alias.to_le_bytes());
            alias += 1;
        }
        p.raw(&[0, 1, 0, 1]); // no chained indexes, one overload, one parameter
        p.string("args");
        p.raw(&(0x100000u32 | 70).to_le_bytes()); // valid RAWTEXT
        p.raw(&[1, 0]);
    }
    p.raw(&[0, 0]); // soft enums and constraints
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::{wire::Reader, Game},
        config::Settings,
    };
    use std::{collections::HashSet, sync::atomic::Ordering};

    #[test]
    fn hints_match_permissions_aliases_and_protocol_2259() -> anyhow::Result<()> {
        let mut labels = HashSet::new();
        for cmd in COMMANDS {
            for name in std::iter::once(cmd.name).chain(cmd.aliases.iter().copied()) {
                assert!(labels.insert(name));
                assert_eq!(lookup(name).unwrap().name, cmd.name);
            }
        }
        for op in [false, true] {
            let packet = available(op);
            let mut r = Reader(&packet.0);
            assert_eq!(r.uint()?, 0x4c);
            let mut values = Vec::new();
            for _ in 0..r.uint()? {
                values.push(r.string()?);
            }
            assert_eq!(r.take(2)?, [0; 2]);
            let mut enums = Vec::new();
            for _ in 0..r.uint()? {
                assert!(r.string()?.ends_with("Aliases"));
                let mut v = Vec::new();
                for _ in 0..r.uint()? {
                    let index = u32::from_le_bytes(r.take(4)?.try_into()?);
                    v.push(values[index as usize]);
                }
                enums.push(v);
            }
            assert_eq!(r.uint()?, 0);
            let mut seen = HashSet::new();
            for _ in 0..r.uint()? {
                let name = r.string()?;
                let cmd = lookup(name).unwrap();
                assert!(seen.insert(name));
                assert_eq!(r.string()?, cmd.description);
                assert_eq!(r.take(2)?, [0; 2]);
                assert_eq!(r.string()?, "any");
                let index = i32::from_le_bytes(r.take(4)?.try_into()?);
                if cmd.aliases.is_empty() {
                    assert_eq!(index, -1);
                } else {
                    let mut labels = cmd.aliases.to_vec();
                    labels.push(name);
                    assert_eq!(enums[index as usize], labels);
                }
                assert_eq!(r.take(4)?, [0, 1, 0, 1]);
                assert_eq!(r.string()?, "args");
                assert_eq!(r.take(6)?, [70, 0, 16, 0, 1, 0]);
            }
            assert_eq!(r.take(2)?, [0, 0]);
            r.end()?;
            assert_eq!(seen.contains("stop"), op);
            assert_eq!(seen.contains("list"), op);
            assert!(!seen.contains("help"));
            assert!(seen.contains("clear"));
            assert_eq!(
                seen.len(),
                COMMANDS.iter().filter(|c| c.permitted(op, false)).count() - 1
            );
        }
        Ok(())
    }

    #[test]
    fn help_console_and_player_privileges() -> anyhow::Result<()> {
        let game = Game::new(&Settings::parse("").unwrap())?;
        game.set_plugins(&["Z v1".into(), "A v2".into()]);
        assert_eq!(game.targeted(None, "pl", ""), "Plugins (2): A v2, Z v1");
        assert!(game.targeted(None, "?", "").contains("/stop:"));
        assert!(game.targeted(None, "help", "w").contains("/tell <player>"));
        let user = Some("Ordinary");
        for name in ["plugins", "pl", "save-off", "stop", "list", "seed"] {
            assert!(game.targeted(user, name, "").contains("permission"));
            assert_eq!(game.targeted(user, "help", name), "Unknown command");
        }
        assert!(!game.stop_requested.load(Ordering::Relaxed));
        assert!(game.autosave.load(Ordering::Relaxed));
        assert!(game.targeted(user, "clear", "Alice").contains("permission"));
        assert_eq!(game.targeted(user, "clear", "@s"), "Player not found");
        let page = game.targeted(user, "?", "999");
        assert!(page.contains("/clear:") && !page.contains("/stop:"));
        Ok(())
    }
}
