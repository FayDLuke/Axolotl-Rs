//! Common Bedrock session state. No transport-specific headers or socket I/O.
mod auth;
pub mod wire;
pub mod world;

use crate::{config::Settings, network::NETWORK_VERSION};
use anyhow::{bail, ensure, Result};
use auth::{Auth, Player};
use std::{
    collections::{HashMap, HashSet},
    fs,
    net::IpAddr,
    sync::Mutex,
};
use uuid::Uuid;
use wire::Packet;

struct Slot {
    name: String,
    actor: u32,
    active: bool,
}
pub struct Game {
    auth: Auth,
    settings: Settings,
    players: Mutex<HashMap<Uuid, Slot>>,
    allowed: HashSet<String>,
    banned: HashSet<String>,
    banned_ips: HashSet<String>,
}
fn entries(path: &str) -> Result<HashSet<String>> {
    let input = match fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        other => other?,
    };
    Ok(input
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('|').next().unwrap().trim().to_ascii_lowercase())
        .collect())
}
impl Game {
    pub fn new(settings: &Settings) -> Result<Self> {
        let mut allowed = entries("white-list.txt")?;
        allowed.extend(entries("ops.txt")?);
        Ok(Self {
            auth: Auth::default(),
            settings: settings.clone(),
            players: Mutex::default(),
            allowed,
            banned: entries(if std::path::Path::new("banned-players.txt").exists() {
                "banned-players.txt"
            } else {
                "banned.txt"
            })?,
            banned_ips: entries("banned-ips.txt")?,
        })
    }
    pub fn names(&self) -> Vec<String> {
        let players = self.players.lock().unwrap();
        let mut names: Vec<_> = players
            .values()
            .filter(|s| s.active)
            .map(|s| s.name.clone())
            .collect();
        names.sort_unstable();
        names
    }
    fn reserve(&self, player: &Player, ip: IpAddr) -> Result<u32> {
        let name = player.name.to_ascii_lowercase();
        ensure!(
            !self.settings.whitelist || self.allowed.contains(&name),
            "not whitelisted"
        );
        ensure!(
            !self.banned.contains(&name) && !self.banned_ips.contains(&ip.to_string()),
            "banned"
        );
        let mut players = self.players.lock().unwrap();
        ensure!(
            (players.len() as i64) < self.settings.max_players,
            "server full"
        );
        ensure!(
            !players.contains_key(&player.uuid)
                && !players.values().any(|v| v.name.eq_ignore_ascii_case(&name)),
            "duplicate login"
        );
        let actor = (1..=players.len() as u32 + 1)
            .find(|id| !players.values().any(|s| s.actor == *id))
            .unwrap();
        players.insert(
            player.uuid,
            Slot {
                name: player.name.clone(),
                actor,
                active: false,
            },
        );
        Ok(actor)
    }
}
#[derive(PartialEq, Eq)]
enum Phase {
    Login,
    Packs,
    Stack,
    Ready,
    Playing,
}
pub struct Session<'a> {
    game: &'a Game,
    ip: IpAddr,
    binding: Option<[u8; 32]>,
    player: Option<Player>,
    phase: Phase,
    actor: u32,
    view: world::View,
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(player) = &self.player {
            self.game.players.lock().unwrap().remove(&player.uuid);
        }
    }
}
pub fn disconnect(message: &str) -> Packet {
    let mut p = Packet::new(5);
    p.raw(&[0, 0]);
    p.string(message);
    p.string("");
    p
}
pub fn status(code: u32) -> Packet {
    let mut p = Packet::new(2);
    p.raw(&code.to_be_bytes());
    p
}
fn packs() -> Packet {
    let mut p = Packet::new(6);
    p.raw(&[0, 0, 0, 1]);
    p.raw(&[0; 16]);
    p.string("");
    p.uint(0);
    p
}
fn stack() -> Packet {
    let mut p = Packet::new(7);
    p.raw(&[0, 0]);
    p.string(NETWORK_VERSION);
    p.raw(&[0; 6]);
    p
}
impl<'a> Session<'a> {
    pub fn new(game: &'a Game, ip: IpAddr, binding: Option<[u8; 32]>) -> Self {
        Self {
            game,
            ip,
            binding,
            player: None,
            phase: Phase::Login,
            actor: 0,
            view: Default::default(),
        }
    }
    pub fn ready(&self) -> bool {
        matches!(self.phase, Phase::Ready | Phase::Playing)
    }
    pub fn playing(&self) -> bool {
        self.phase == Phase::Playing
    }
    pub fn start_game(&self) -> Packet {
        world::start_game(&self.game.settings, self.actor)
    }
    pub fn tick(&mut self) -> Vec<Packet> {
        self.view.tick()
    }
    pub async fn receive(&mut self, frame: &[u8]) -> Result<Vec<Packet>> {
        let batch = wire::decode(frame)?;
        let mut output = Vec::new();
        for (id, mut r) in wire::split(&batch)? {
            match id {
                1 if self.phase == Phase::Login => {
                    let player = self
                        .game
                        .auth
                        .login(r, self.game.settings.online, self.binding)
                        .await?;
                    self.actor = self.game.reserve(&player, self.ip)?;
                    self.player = Some(player);
                    self.phase = Phase::Packs;
                    output.extend([status(0), packs()]);
                    continue;
                }
                8 => {
                    let ordinal = r.uint()?;
                    let label = r.string()?;
                    match (ordinal, label) {
                        (1, "downloading") if self.phase == Phase::Packs => {
                            ensure!(r.uint()? == 0, "unknown pack")
                        }
                        (2, "downloadingfinished") if self.phase == Phase::Packs => {
                            self.phase = Phase::Stack;
                            output.push(stack());
                        }
                        (3, "resourcepackstackfinished") if self.phase == Phase::Stack => {
                            self.phase = Phase::Ready
                        }
                        _ => bail!("unexpected pack response"),
                    }
                }
                0x45 if self.ready() => {
                    self.view
                        .request(&mut r, &self.game.settings, &mut output)?
                }
                0x71 if self.phase == Phase::Ready => {
                    ensure!(
                        self.view.spawned() && r.uint()? == self.actor,
                        "invalid spawn acknowledgement"
                    );
                    r.end()?;
                    let player = self.player.as_ref().unwrap();
                    self.game
                        .players
                        .lock()
                        .unwrap()
                        .get_mut(&player.uuid)
                        .unwrap()
                        .active = true;
                    self.phase = Phase::Playing;
                }
                0x90 if self.playing() => {
                    self.view.movement(r, &mut output)?;
                    continue;
                }
                0x138 if self.player.is_some() => {
                    r.int()?;
                    match r.byte()? {
                        0 => {}
                        1 => {
                            r.take(4)?;
                        }
                        _ => bail!("invalid loading screen ID"),
                    }
                }
                0x81 if self.player.is_some() => ensure!(r.byte()? <= 1, "invalid cache flag"),
                0x73 if self.player.is_some() => {
                    let stamp = r.take(8)?;
                    match r.byte()? {
                        0 => {}
                        1 => {
                            let mut reply = Packet::new(id);
                            reply.raw(stamp);
                            reply.raw(&[0]);
                            output.push(reply)
                        }
                        _ => bail!("invalid latency flag"),
                    }
                }
                1 | 5 | 0x71 => bail!("unexpected session packet"),
                // Other game packets are ignored until their gameplay handlers are ported.
                _ if self.ready() => continue,
                _ => bail!("unexpected login packet"),
            }
            r.end()?;
        }
        Ok(output)
    }
}
