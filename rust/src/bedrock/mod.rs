//! Common Bedrock session state. No transport-specific headers or socket I/O.
mod auth;
pub mod wire;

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

pub struct Game {
    auth: Auth,
    settings: Settings,
    players: Mutex<HashMap<Uuid, String>>,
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
    fn reserve(&self, player: &Player, ip: IpAddr) -> Result<()> {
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
                && !players.values().any(|v| v.eq_ignore_ascii_case(&name)),
            "duplicate login"
        );
        players.insert(player.uuid, player.name.clone());
        Ok(())
    }
}
#[derive(PartialEq, Eq)]
enum Phase {
    Login,
    Packs,
    Stack,
    Ready,
}
pub struct Session<'a> {
    game: &'a Game,
    ip: IpAddr,
    binding: Option<[u8; 32]>,
    player: Option<Player>,
    phase: Phase,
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
        }
    }
    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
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
                    self.game.reserve(&player, self.ip)?;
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
                _ => bail!("unexpected login packet"),
            }
            r.end()?;
        }
        Ok(output)
    }
}
