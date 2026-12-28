//! Wire formats from ServerPongData, QueryInfo and QueryHandler at upstream 31a62bd.
use crate::config::{GameMode, Settings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use std::net::IpAddr;

const MAGIC: [u8; 16] = [
    0, 255, 255, 0, 254, 254, 254, 254, 253, 253, 253, 253, 18, 52, 86, 120,
];
pub const PROTOCOL: u32 = 2259;
pub const NETWORK_VERSION: &str = "1.26.70";
pub const ENGINE: &str = "Axolotl-PM 5.53.1+dev";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueryInfo {
    pub name: String,
    pub world: String,
    pub players: i64,
    #[serde(skip)]
    pub names: Vec<String>,
    pub max_players: i64,
    pub list_plugins: bool,
}
impl QueryInfo {
    pub fn new(s: &Settings) -> Self {
        Self {
            name: s.motd.clone(),
            world: s.world.clone(),
            players: 0,
            names: Vec::new(),
            max_players: s.max_players,
            list_plugins: true,
        }
    }
}

/// Cached once per regeneration. Only the echoed timestamp/session ID varies by packet.
pub struct Responses {
    pong: Vec<u8>,
    short: Vec<u8>,
    long: Vec<u8>,
    query: bool,
}
impl Responses {
    pub fn build(
        s: &Settings,
        q: &QueryInfo,
        plugins: &[String],
        id: u64,
    ) -> Result<Self, &'static str> {
        let (mode, kind) = match s.mode {
            GameMode::Survival => ("Survival", "SMP"),
            GameMode::Adventure => ("Adventure", "SMP"),
            _ => ("Creative", "CMP"),
        };
        // QueryInfo::setServerName affects Query only. RakNet uses the network MOTD.
        let motd = s.motd.replace(';', r"\;").trim_end_matches('\\').to_owned();
        let data = format!(
            "MCPE;{motd};{PROTOCOL};{NETWORK_VERSION};{};{};{id};Axolotl-PM;{mode};1;{};{};0;{};{};",
            q.players,
            q.max_players,
            s.port,
            s.port6,
            s.online as u8,
            (!s.online) as u8
        );
        let len = u16::try_from(data.len()).map_err(|_| "MOTD too long")?;
        let mut pong = id.to_be_bytes().to_vec();
        pong.extend(MAGIC);
        pong.extend(len.to_be_bytes());
        pong.extend(data.bytes());

        let mut short = format!(
            "{}\0{kind}\0{}\0{}\0{}\0",
            q.name, q.world, q.players, q.max_players
        )
        .into_bytes();
        short.extend(s.port.to_le_bytes());
        short.extend(format!("{}\0", s.ip).bytes());
        let mut listed = ENGINE.to_owned();
        if q.list_plugins && !plugins.is_empty() {
            listed.push_str(": ");
            listed.push_str(&plugins.join("; "));
        }
        let mut long = b"splitnum\0\x80\0".to_vec();
        for (key, value) in [
            ("hostname", q.name.as_str()),
            ("gametype", kind),
            ("game_id", "MINECRAFTPE"),
            ("version", "v26.70"),
            ("server_engine", ENGINE),
            ("plugins", &listed),
            ("map", &q.world),
            ("numplayers", &q.players.to_string()),
            ("maxplayers", &q.max_players.to_string()),
            ("whitelist", if s.whitelist { "on" } else { "off" }),
            ("hostip", &s.ip.to_string()),
            ("hostport", &s.port.to_string()),
        ] {
            long.extend(key.bytes());
            long.push(0);
            long.extend(value.bytes());
            long.push(0);
        }
        long.extend(b"\0\x01player_\0\0");
        for name in &q.names {
            long.extend(name.bytes());
            long.push(0);
        }
        long.push(0);
        if pong.len() + 9 > 65507 || short.len() + 5 > 65507 || long.len() + 5 > 65507 {
            return Err("response exceeds UDP datagram limit");
        }
        Ok(Self {
            pong,
            short,
            long,
            query: s.query,
        })
    }

    pub fn reply(&self, packet: &[u8], ip: IpAddr, secret: &[u8; 16]) -> Option<Vec<u8>> {
        if matches!(packet.first(), Some(1 | 2)) && packet.len() == 33 && packet[9..25] == MAGIC {
            let mut out = vec![0x1c];
            out.extend(&packet[1..9]);
            out.extend(&self.pong);
            return Some(out);
        }
        if !self.query || !packet.starts_with(b"\xfe\xfd") {
            return None;
        }
        let mut out = packet.get(2..7)?.to_vec();
        match out[0] {
            9 => out.extend(format!("{}\0", token(ip, secret)).bytes()),
            0 => {
                if packet.get(7..11)? != token(ip, secret).to_be_bytes() {
                    return None;
                }
                out.extend(if packet.len() == 15 {
                    &self.long
                } else {
                    &self.short
                });
            }
            _ => return None,
        }
        Some(out)
    }
}

fn token(ip: IpAddr, secret: &[u8; 16]) -> i32 {
    let digest = Sha512::new()
        .chain_update(format!("{ip}:"))
        .chain_update(secret)
        .finalize();
    i32::from_be_bytes(digest[7..11].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn truncated_and_unknown_packets() {
        let s = Settings::parse("").unwrap();
        let response = Responses::build(&s, &QueryInfo::new(&s), &[], 1).unwrap();
        let ip = "127.0.0.1".parse().unwrap();
        let mut ping = vec![1; 33];
        ping[9..25].copy_from_slice(&MAGIC);
        for size in 0..33 {
            assert!(response.reply(&ping[..size], ip, &[0; 16]).is_none())
        }
        ping[9] = 3;
        assert!(response.reply(&ping, ip, &[0; 16]).is_none());
        for size in 0..11 {
            assert!(response
                .reply(&b"\xfe\xfd\0abcd1234"[..size], ip, &[0; 16])
                .is_none());
        }
    }
    #[test]
    fn query_can_be_disabled() {
        let s = Settings::parse("enable-query=off").unwrap();
        let r = Responses::build(&s, &QueryInfo::new(&s), &[], 0).unwrap();
        assert!(r
            .reply(b"\xfe\xfd\x09abcd", "::1".parse().unwrap(), &[0; 16])
            .is_none());
    }
}
