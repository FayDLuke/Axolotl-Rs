//! Server access lists and defaults shared by console, login and player commands.
use super::{atomic_write, commands::argument, disconnect, Game, GameMode, Settings};
use anyhow::{ensure, Result};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
};
use time::{macros::format_description, OffsetDateTime};

const STAMP: &[time::format_description::BorrowedFormatItem<'_>] = format_description!(
    "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]"
);

fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

fn key(line: &str) -> Option<&str> {
    let name = line.split('|').next()?.trim();
    (!name.is_empty() && !name.starts_with('#')).then_some(name)
}

fn names(text: &str) -> HashSet<String> {
    text.lines()
        .filter_map(key)
        .map(str::to_ascii_lowercase)
        .collect()
}

fn rewrite(path: &Path, keep: impl Fn(&str) -> bool, append: Option<&str>) -> Result<String> {
    let mut text = String::new();
    for line in read(path)?.lines().filter(|line| keep(line)) {
        text.push_str(line);
        text.push('\n');
    }
    if let Some(line) = append {
        text.push_str(line);
        text.push('\n');
    }
    atomic_write(path, text.as_bytes(), path.try_exists()?)?;
    Ok(text)
}

fn set_property(path: &Path, property: &str, value: &str) -> Result<()> {
    rewrite(
        path,
        |line| {
            !line
                .split_once('=')
                .is_some_and(|(k, _)| k.trim() == property)
        },
        Some(&format!("{property}={value}")),
    )?;
    Ok(())
}

fn update_name(path: &Path, name: &str, add: bool) -> Result<HashSet<String>> {
    let text = rewrite(
        path,
        |line| !key(line).is_some_and(|k| k.eq_ignore_ascii_case(name)),
        add.then_some(name),
    )?;
    Ok(names(&text))
}

struct Bans {
    path: PathBuf,
    ips: bool,
    entries: HashMap<String, Option<OffsetDateTime>>,
}

fn normalize(value: &str, ips: bool) -> String {
    if ips {
        if let Ok(ip) = value.parse::<IpAddr>() {
            return ip.to_canonical().to_string();
        }
    }
    value.to_ascii_lowercase()
}

impl Bans {
    fn open(path: PathBuf, ips: bool) -> Result<Self> {
        let text = read(&path)?;
        let mut list = Self {
            path,
            ips,
            entries: HashMap::new(),
        };
        list.parse(&text);
        Ok(list)
    }
    fn parse(&mut self, text: &str) {
        self.entries.clear();
        for line in text.lines() {
            let Some(name) = key(line) else { continue };
            // Legacy one-column bans and unrecognized expiry fields stay active.
            let until = line
                .split('|')
                .nth(3)
                .and_then(|v| OffsetDateTime::parse(v.trim(), STAMP).ok());
            self.entries.insert(normalize(name, self.ips), until);
        }
    }
    fn contains(&self, key: &str) -> bool {
        self.entries
            .get(key)
            .is_some_and(|until| until.is_none_or(|t| t > OffsetDateTime::now_utc()))
    }
    fn change(&mut self, name: &str, ban: Option<(&str, &str)>) -> Result<()> {
        let entry = if let Some((source, reason)) = ban {
            let date = OffsetDateTime::now_utc().format(STAMP)?;
            Some(format!("{name}|{date}|{source}|Forever|{reason}"))
        } else {
            None
        };
        let text = rewrite(
            &self.path,
            |line| !key(line).is_some_and(|k| normalize(k, self.ips) == name),
            entry.as_deref(),
        )?;
        self.parse(&text);
        Ok(())
    }
    fn list(&self) -> String {
        listing(self.entries.keys().filter(|k| self.contains(k)))
    }
}
fn listing<'a>(values: impl Iterator<Item = &'a String>) -> String {
    let mut items = values.map(String::as_str).collect::<Vec<_>>();
    items.sort_unstable();
    format!("{}: {}", items.len(), items.join(", "))
}

pub(super) struct Access {
    dir: PathBuf,
    properties: PathBuf,
    pub operators: HashSet<String>,
    allowed: HashSet<String>,
    whitelist: bool,
    banned: Bans,
    ips: Bans,
    pub mode: GameMode,
}

impl Access {
    pub fn open(dir: &Path, settings: &Settings) -> Result<Self> {
        let mut path = dir.join("banned-players.txt");
        if !path.try_exists()? && dir.join("banned.txt").try_exists()? {
            path = dir.join("banned.txt");
        }
        Ok(Self {
            dir: dir.to_owned(),
            properties: dir.join(&settings.properties),
            operators: names(&read(&dir.join("ops.txt"))?),
            allowed: names(&read(&dir.join("white-list.txt"))?),
            whitelist: settings.whitelist,
            banned: Bans::open(path, false)?,
            ips: Bans::open(dir.join("banned-ips.txt"), true)?,
            mode: settings.mode,
        })
    }
    fn allowed(&self, name: &str) -> bool {
        !self.whitelist || self.operators.contains(name) || self.allowed.contains(name)
    }
    pub fn check(&self, name: &str, ip: IpAddr) -> Result<()> {
        ensure!(self.allowed(name), "not whitelisted");
        ensure!(
            !self.banned.contains(name) && !self.ips.contains(&ip.to_canonical().to_string()),
            "banned"
        );
        Ok(())
    }
}

pub(super) fn handles(cmd: &str) -> bool {
    matches!(
        cmd,
        "op" | "deop"
            | "whitelist"
            | "ban"
            | "pardon"
            | "unban"
            | "ban-ip"
            | "pardon-ip"
            | "unban-ip"
            | "banlist"
            | "defaultgamemode"
    )
}

fn valid_name(value: &str) -> bool {
    value.trim() == value && super::auth::valid_username(value)
}

fn persist<T>(result: Result<T>) -> Result<T, &'static str> {
    result.map_err(|err| {
        eprintln!("Access list or property update failed: {err:#}");
        "Could not update server files"
    })
}

impl Game {
    pub fn refresh_settings(&self, settings: &mut Settings) {
        let acl = self.access.read().unwrap();
        settings.whitelist = acl.whitelist;
        settings.mode = acl.mode;
    }
    pub(super) fn is_op(&self, name: &str) -> bool {
        self.access
            .read()
            .unwrap()
            .operators
            .contains(&name.to_ascii_lowercase())
    }
    pub(super) fn hardcore_ban(&self, name: &str) -> Result<()> {
        let mut acl = self.access.write().unwrap();
        let key = name.to_ascii_lowercase();
        if !acl.banned.contains(&key) {
            acl.banned
                .change(&key, Some(("Server", "Died in hardcore mode")))?;
        }
        Ok(())
    }
    pub(super) fn access_command(
        &self,
        sender: Option<&str>,
        cmd: &str,
        args: &str,
    ) -> Result<String, &'static str> {
        let (arg, rest) = argument(args).unwrap_or(("", ""));
        let name = arg.to_ascii_lowercase();
        let ip = if matches!(cmd, "ban-ip" | "pardon-ip" | "unban-ip") {
            Some(
                arg.parse::<IpAddr>()
                    .ok()
                    .or_else(|| {
                        if cmd != "ban-ip" || arg.is_empty() {
                            return None;
                        }
                        let players = self.players.lock().unwrap();
                        super::commands::by_prefix(players.values(), arg).map(|slot| slot.ip)
                    })
                    .ok_or("Invalid IP or player")?
                    .to_canonical()
                    .to_string(),
            )
        } else {
            None
        };
        let mut acl = self.access.write().unwrap();
        if sender.is_some_and(|s| !acl.operators.contains(&s.to_ascii_lowercase())) {
            return Err("You do not have permission to use this command");
        }
        let mut enforce = None;
        let message = match cmd {
            "op" | "deop" if valid_name(arg) && rest.is_empty() => {
                acl.operators = persist(update_name(&acl.dir.join("ops.txt"), &name, cmd == "op"))?;
                format!("{arg} operator: {}", cmd == "op")
            }
            "whitelist" => {
                let path = acl.dir.join("white-list.txt");
                match name.as_str() {
                    "on" | "off" if rest.is_empty() => {
                        persist(set_property(&acl.properties, "white-list", &name))?;
                        acl.whitelist = name == "on";
                    }
                    "reload" if rest.is_empty() => {
                        acl.allowed = names(&persist(read(&path).map_err(Into::into))?)
                    }
                    "list" if rest.is_empty() => return Ok(listing(acl.allowed.iter())),
                    "add" | "remove" => {
                        let Some((player, "")) = argument(rest).filter(|(p, _)| valid_name(p))
                        else {
                            return Err("Specify a valid player");
                        };
                        acl.allowed = persist(update_name(
                            &path,
                            &player.to_ascii_lowercase(),
                            name == "add",
                        ))?;
                    }
                    _ => return Err("Usage: /whitelist on|off|reload|list|add|remove [player]"),
                }
                if acl.whitelist && matches!(name.as_str(), "on" | "reload" | "remove") {
                    enforce = Some("You are not whitelisted on this server".to_owned());
                }
                format!("Whitelist {args}")
            }
            "banlist" if args.is_empty() || !name.is_empty() && rest.is_empty() => {
                return match name.as_str() {
                    "" | "players" => Ok(acl.banned.list()),
                    "ips" => Ok(acl.ips.list()),
                    _ => Err("Usage: /banlist [players|ips]"),
                }
            }
            "ban" | "pardon" | "unban" | "ban-ip" | "pardon-ip" | "unban-ip" => {
                let ban = matches!(cmd, "ban" | "ban-ip");
                if (!ban && !rest.is_empty()) || rest.contains('|') {
                    return Err("Invalid ban arguments");
                }
                let (list, key) = if let Some(ip) = ip {
                    (&mut acl.ips, ip)
                } else if valid_name(arg) {
                    (&mut acl.banned, name)
                } else {
                    return Err("Specify a valid player");
                };
                persist(list.change(&key, ban.then_some((sender.unwrap_or("CONSOLE"), rest))))?;
                if ban {
                    enforce = Some(if rest.is_empty() {
                        "You have been banned".into()
                    } else {
                        format!("You have been banned: {rest}")
                    });
                }
                format!("{} {key}", if ban { "Banned" } else { "Pardoned" })
            }
            "defaultgamemode" => {
                let mode = GameMode::parse(args).ok_or("Usage: /defaultgamemode <mode>")?;
                persist(set_property(
                    &acl.properties,
                    "gamemode",
                    &format!("{mode:?}").to_ascii_lowercase(),
                ))?;
                acl.mode = mode;
                format!("Default game mode set to {mode:?}")
            }
            _ => return Err("Invalid command arguments"),
        };
        // Admission also takes players before access. Never reverse that order.
        drop(acl);
        if let Some(reason) = enforce {
            let players = self.players.lock().unwrap();
            let acl = self.access.read().unwrap();
            for slot in players.values() {
                let name = slot.player.name.to_ascii_lowercase();
                if acl.check(&name, slot.ip).is_err() {
                    let _ = slot
                        .inbox
                        .lock()
                        .unwrap()
                        .deliver(disconnect(&reason), true);
                }
            }
        }
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::{player, Phase, Player, Session};
    use std::sync::Arc;
    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fixture() -> Result<(Dir, Game)> {
        let dir =
            Dir(std::env::temp_dir().join(format!("axolotl-access-{}", getrandom::u64().unwrap())));
        fs::create_dir(&dir.0)?;
        let mut settings = Settings::parse("xbox-auth=off").unwrap();
        settings.properties = "custom.properties".into();
        let mut game = Game::new(&settings)?;
        *game.access.get_mut().unwrap() = Access::open(&dir.0, &settings)?;
        Ok((dir, game))
    }

    fn session<'a>(game: &'a Game, name: &str, n: u128, ip: &str) -> Result<Session<'a>> {
        let player = Arc::new(Player {
            name: name.into(),
            uuid: uuid::Uuid::from_u128(n),
            xuid: String::new(),
            skin: vec![],
        });
        let ip = ip.parse()?;
        let mut s = Session::new(game, ip, None);
        s.actor = game.reserve(&player, ip, s.inbox.clone())?;
        game.players
            .lock()
            .unwrap()
            .get_mut(&player.uuid)
            .unwrap()
            .active = true;
        s.player = Some(player);
        s.phase = Phase::Playing;
        Ok(s)
    }

    #[test]
    fn ops_whitelist_and_defaults_live_and_after_restart() -> Result<()> {
        let (dir, game) = fixture()?;
        let path = dir.0.join("custom.properties");
        fs::write(
            &path,
            "# untouched\ngamemode=adventure\nmotd=Keep me\nwhite-list=off\nwhite-list = false",
        )?;
        let mut alice = session(&game, "Alice", 1, "127.0.0.1")?;
        let bob = session(&game, "Bob Two", 2, "127.0.0.2")?;
        let eve = session(&game, "Eve", 3, "127.0.0.3")?;
        assert!(game
            .targeted(Some("Alice"), "op", "Alice")
            .contains("permission"));
        assert!(!dir.0.join("ops.txt").exists());
        game.targeted(None, "op", "ALIce");
        let abilities = player::abilities(1, &GameMode::Survival, true, false);
        let packets = alice.tick();
        assert!(packets.iter().any(|p| p.0 == abilities.0));
        assert!(packets
            .iter()
            .any(|p| p.0 == crate::bedrock::catalog::available(true).0));
        game.targeted(Some("Alice"), "whitelist", "add \"Bob Two\"");
        game.targeted(Some("Alice"), "whitelist", "on");
        assert_eq!(game.targeted(None, "whitelist", "list"), "1: bob two");
        assert!(alice.take_final().is_none() && bob.take_final().is_none());
        assert_eq!(eve.take_final().unwrap().0[0], 5);
        assert!(session(&game, "New", 4, "127.0.0.1").is_err());
        fs::write(dir.0.join("white-list.txt"), "New\n")?;
        game.targeted(None, "whitelist", "reload");
        assert_eq!(bob.take_final().unwrap().0[0], 5);
        game.targeted(None, "defaultgamemode", "c");
        assert_eq!(alice.mode(), GameMode::Survival);
        let new = session(&game, "New", 4, "127.0.0.1")?;
        assert_eq!(new.mode(), GameMode::Creative);
        game.targeted(None, "whitelist", "remove new");
        assert!(new.take_final().is_some());
        let text = fs::read_to_string(&path)?;
        assert_eq!(
            text,
            "# untouched\nmotd=Keep me\nwhite-list=on\ngamemode=creative\n"
        );
        assert!(!dir.0.join("server.properties").exists());
        let saved = Access::open(&dir.0, &Settings::parse(&text).unwrap())?;
        assert!(saved.allowed("alice") && !saved.allowed("bob two"));
        assert_eq!(saved.mode, GameMode::Creative);
        game.targeted(None, "whitelist", "off");
        game.targeted(Some("Alice"), "deop", "alice");
        let abilities = player::abilities(1, &GameMode::Survival, false, false);
        let packets = alice.tick();
        assert!(packets.iter().any(|p| p.0 == abilities.0));
        assert!(packets
            .iter()
            .any(|p| p.0 == crate::bedrock::catalog::available(false).0));
        assert!(game
            .targeted(Some("Alice"), "ban", "New")
            .contains("permission"));
        Ok(())
    }

    #[test]
    fn ban_pardon_expiration_and_shared_ip() -> Result<()> {
        let (dir, mut game) = fixture()?;
        let bans = dir.0.join("banned.txt");
        fs::write(&bans,"# keep\nPrior\nExpired|2020-01-01 00:00:00 +0000|Server|2021-01-02 03:04:05 +0700|reason\n")?;
        *game.access.get_mut().unwrap() = Access::open(&dir.0, &game.settings)?;
        assert_eq!(game.targeted(None, "banlist", ""), "1: prior");
        let a = session(&game, "Expired", 1, "::ffff:127.0.0.1")?;
        let b = session(&game, "Bob", 2, "127.0.0.1")?;
        let c = session(&game, "Bobby", 3, "::1")?;
        game.targeted(None, "ban-ip", "Bo testing");
        assert_eq!(game.targeted(None, "banlist", "ips"), "1: 127.0.0.1");
        assert!(a.take_final().is_some() && b.take_final().is_some() && c.take_final().is_none());
        assert!(session(&game, "New", 4, "127.0.0.1").is_err());
        game.targeted(None, "unban-ip", "127.0.0.1");
        let new = session(&game, "New", 4, "127.0.0.1")?;
        game.targeted(None, "ban", "NEW reason here");
        assert!(new.take_final().is_some());
        assert_eq!(game.targeted(None, "banlist", "players"), "2: new, prior");
        let saved = fs::read_to_string(&bans)?;
        assert!(
            saved.starts_with("# keep\nPrior\nExpired|")
                && saved.ends_with("|CONSOLE|Forever|reason here\n")
        );
        assert!(Access::open(&dir.0, &game.settings)?.banned.contains("new"));
        game.targeted(None, "pardon", "new");
        assert_eq!(game.targeted(None, "banlist", ""), "1: prior");
        Ok(())
    }

    #[test]
    fn access_invalid_input_and_write_errors_leave_permissions_unchanged() -> Result<()> {
        let (dir, game) = fixture()?;
        for (cmd, args) in [
            ("op", "\"\""),
            ("op", "CONSOLE"),
            ("op", "bad|field"),
            ("whitelist", "add X\nY"),
            ("ban", "Name bad|field"),
            ("defaultgamemode", "none"),
            ("ban-ip", ""),
        ] {
            game.targeted(None, cmd, args);
        }
        assert!(fs::read_dir(&dir.0)?.next().is_none());
        fs::create_dir(dir.0.join("ops.txt"))?;
        assert!(game.targeted(None, "op", "Alice").contains("Could not"));
        assert!(!game.is_op("Alice"));
        Ok(())
    }
}
