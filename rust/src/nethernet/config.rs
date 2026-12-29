use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{net::IpAddr, path::PathBuf};
use webrtc::ice_transport::ice_server::RTCIceServer;

#[derive(Default, Deserialize)]
pub struct File {
    #[serde(default)]
    pub network: Network,
    #[serde(default)]
    pub transport: Transport,
    #[serde(default)]
    pub player: crate::bedrock::PlayerOptions,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "kebab-case", default)]
pub struct Network {
    pub max_mtu_size: Option<u16>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Transport {
    pub name: Option<String>,
    pub nethernet: Options,
}

impl File {
    pub fn read() -> Result<Self> {
        match std::fs::read_to_string("pocketmine.yml") {
            Ok(text) => Ok(serde_yaml::from_str::<File>(&text).context("invalid pocketmine.yml")?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
}
impl Transport {
    pub fn enabled(&self, kind: &str) -> bool {
        self.name
            .as_deref()
            .unwrap_or("nethernet,raknet")
            .split(',')
            .any(|v| v.trim().eq_ignore_ascii_case(kind))
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Options {
    pub key_file: Option<PathBuf>,
    pub identity_domain: Option<String>,
    pub mtu: Option<usize>,
    pub ice_udp_mux: bool,
    pub port_range: Option<Vec<u16>>,
    pub advertise_addresses: Option<Vec<IpAddr>>,
    pub ice_servers: Option<Vec<Ice>>,
    pub builtin_signaling: Signaling,
    pub sctp_recovery_profile: Option<String>,
}
#[derive(Deserialize)]
pub struct Ice {
    #[serde(rename = "type")]
    kind: String,
    host: String,
    port: Option<u16>,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Signaling {
    pub enabled: Option<bool>,
    pub port: u16,
    pub tls: Tls,
    pub reverse_proxy: Proxy,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Tls {
    pub certificate: Option<PathBuf>,
    pub key: Option<PathBuf>,
    pub passphrase: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Proxy {
    pub enabled: bool,
    pub header: Option<String>,
    pub trusted_ips: Option<Vec<String>>,
}

impl Options {
    pub fn range(&self) -> Result<Option<(u16, u16)>> {
        match self.port_range.as_deref() {
            None | Some([]) => Ok(None),
            Some([a, b]) if *a != 0 && a <= b => Ok(Some((*a, *b))),
            _ => anyhow::bail!("port-range must be [min, max] within 1..65535"),
        }
    }
    pub fn servers(&self) -> Result<Vec<RTCIceServer>> {
        self.ice_servers
            .iter()
            .flatten()
            .map(|s| {
                let port = s.port.unwrap_or(3478);
                ensure!(
                    port > 0 && !s.host.is_empty() && !s.host.contains(['@', '/', '?', '#']),
                    "invalid ICE endpoint"
                );
                let host = if s.host.parse::<std::net::Ipv6Addr>().is_ok() {
                    format!("[{}]", s.host)
                } else {
                    s.host.clone()
                };
                let mut rtc = RTCIceServer {
                    urls: vec![format!("{}:{host}:{port}", s.kind)],
                    ..Default::default()
                };
                match s.kind.as_str() {
                    "stun" => {}
                    "turn" => {
                        ensure!(!self.ice_udp_mux, "TURN is incompatible with ice-udp-mux");
                        rtc.username = s
                            .username
                            .clone()
                            .filter(|s| !s.is_empty())
                            .context("TURN username missing")?;
                        rtc.credential = s
                            .password
                            .clone()
                            .filter(|s| !s.is_empty())
                            .context("TURN password missing")?;
                    }
                    _ => anyhow::bail!("unknown ICE server type"),
                }
                Ok(rtc)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upstream_configuration() {
        let t = serde_yaml::from_str::<File>(include_str!("../../../resources/pocketmine.yml"))
            .unwrap()
            .transport;
        assert!(t.enabled("raknet") && t.enabled("nethernet"));
        assert!(t.nethernet.servers().unwrap().is_empty());
        assert!(t.nethernet.range().unwrap().is_none());
    }
    #[test]
    fn ice_constraints() {
        let o:Options=serde_yaml::from_str("port-range: [100, 99]\nice-udp-mux: true\nice-servers: [{type: turn, host: localhost, username: test, password: test}]").unwrap();
        assert!(o.range().is_err());
        assert!(o.servers().is_err());
    }
}
