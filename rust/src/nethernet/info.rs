use crate::{
    config::{GameMode, Settings},
    network::QueryInfo,
};
use serde::Serialize;

// Axolotl-PM NetherNetInterface::getServerInfo and NetherNet 0.4 ServerInfoCodec.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    data_version: u8,
    name: String,
    protocol: i32,
    version: &'static str,
    level: &'static str,
    pub players: i32,
    pub max_players: i32,
    game_type: i32,
    editor: bool,
    hardcore: bool,
    online_auth: bool,
    self_signed_auth: bool,
    nonce: String,
    transport_layer: u8,
    connection: i32,
}
impl Info {
    pub fn new(s: &Settings, q: &QueryInfo, nonce: u64) -> Self {
        Self {
            data_version: 7,
            name: s.motd.clone(),
            protocol: crate::network::PROTOCOL as i32,
            version: crate::network::NETWORK_VERSION,
            level: "Axolotl-PM",
            players: q.players as i32,
            max_players: q.max_players as i32,
            game_type: crate::bedrock::world::mode(&s.mode),
            editor: false,
            hardcore: s.hardcore,
            online_auth: s.online,
            self_signed_auth: !s.online,
            nonce: format!("{nonce:016x}"),
            transport_layer: 2,
            connection: 4,
        }
    }
    pub fn set_mode(&mut self, mode: GameMode) {
        self.game_type = crate::bedrock::world::mode(&mode);
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.data_version];
        string(&mut out, &self.name);
        signed(&mut out, self.protocol);
        string(&mut out, self.version);
        string(&mut out, self.level);
        for v in [self.players, self.max_players, self.game_type] {
            signed(&mut out, v)
        }
        out.extend([
            self.editor as u8,
            self.hardcore as u8,
            self.online_auth as u8,
            self.self_signed_auth as u8,
        ]);
        string(&mut out, &self.nonce);
        signed(&mut out, self.connection);
        out
    }
}
pub fn unsigned(out: &mut Vec<u8>, mut n: u32) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn signed(out: &mut Vec<u8>, n: i32) {
    unsigned(out, ((n << 1) ^ (n >> 31)) as u32)
}
fn string(out: &mut Vec<u8>, s: &str) {
    unsigned(out, s.len() as u32);
    out.extend(s.as_bytes())
}
