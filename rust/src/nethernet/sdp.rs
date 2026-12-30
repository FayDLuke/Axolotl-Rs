use super::identity::{self, Identity};
use std::net::IpAddr;

pub struct Offer {
    pub sdp: String,
    pub max_segment: usize,
    pub key: Option<[u8; 32]>,
    pub candidates: usize,
}
pub struct Answer {
    pub sdp: String,
    pub trickle: Vec<String>,
}

pub fn candidate(value: &str) -> bool {
    let fields: Vec<_> = value
        .trim_start_matches("a=")
        .trim_start_matches("candidate:")
        .split_ascii_whitespace()
        .collect();
    fields.len() >= 8
        && fields[6] == "typ"
        && fields[4].parse::<IpAddr>().is_ok()
        && fields[5].parse::<u16>().is_ok()
        && fields[1].parse::<u16>().is_ok()
        && fields[3].parse::<u32>().is_ok()
}
pub(super) fn attribute<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut values = text.lines().filter_map(|s| s.strip_prefix(prefix));
    let value = values.next()?;
    (values.next().is_none() && !value.is_empty()).then_some(value)
}

impl Offer {
    // Include the observed HTTP peer IP when NAT hid it in the host candidates.
    pub fn signaling_peer(&self, ip: IpAddr) -> Option<String> {
        if self.candidates >= 32 {
            return None;
        }
        let mut port = None;
        for value in self
            .sdp
            .lines()
            .filter_map(|l| l.strip_prefix("a=candidate:"))
        {
            let f: Vec<_> = value.split_whitespace().collect();
            if f[4].parse::<IpAddr>().ok() == Some(ip) {
                return None;
            }
            if f[7] == "host" && f[2].eq_ignore_ascii_case("udp") {
                port.get_or_insert(f[5]);
            }
        }
        Some(format!(
            "candidate:signaling 1 udp 1694498815 {ip} {} typ srflx raddr {} rport 0",
            port?,
            unspecified(ip)
        ))
    }

    pub fn parse(input: &str, online: bool) -> Result<Self, u8> {
        if input.len() > 65536
            || input.lines().count() > 1024
            || input.lines().filter(|l| l.starts_with("m=")).count() != 1
        {
            return Err(13);
        }
        let (session, media) = input.split_once("\nm=application ").ok_or(13)?;
        for attr in ["a=ice-ufrag:", "a=ice-pwd:", "a=setup:"] {
            attribute(media, attr).ok_or(13)?;
        }
        let size = attribute(media, "a=max-message-size:")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|s| *s > 1)
            .ok_or(13)?;
        let fp = attribute(input, "a=fingerprint:").ok_or(13)?;
        let key = match attribute(session.trim_end_matches('\r'), "a=identity:") {
            Some(v) => Some(identity::verify(v, fp).map_err(|_| 37)?),
            None if online || input.lines().any(|l| l.starts_with("a=identity:")) => {
                return Err(37)
            }
            None => None,
        };
        let mut candidates = 0;
        let mut sdp = String::new();
        for line in input.lines() {
            if line.starts_with("a=identity:") {
                continue;
            }
            if line.starts_with("a=candidate:") {
                if candidates >= 32 || !candidate(line) {
                    continue;
                }
                candidates += 1;
            }
            sdp.push_str(line);
            sdp.push_str("\r\n");
        }
        Ok(Self {
            sdp,
            max_segment: (size as usize - 1).min(262143),
            key,
            candidates,
        })
    }
}

fn unspecified(ip: IpAddr) -> &'static str {
    if ip.is_ipv4() {
        "0.0.0.0"
    } else {
        "::"
    }
}

// Count actual ICE readers before candidate rewriting. The SDP also
// lists component 2 for the same host, which must not be counted twice.
pub(super) fn local_hosts(sdp: &str) -> [usize; 2] {
    let mut count = [0; 2];
    for candidate in sdp.lines().filter_map(|l| l.strip_prefix("a=candidate:")) {
        let fields: Vec<_> = candidate.split_ascii_whitespace().collect();
        if let [_, "1", _, _, address, _, "typ", "host", ..] = fields.as_slice() {
            if let Ok(ip) = address.parse::<IpAddr>() {
                count[ip.is_ipv6() as usize] += 1;
            }
        }
    }
    count
}

fn advertised(values: &[&str], ips: &[IpAddr]) -> Vec<String> {
    let mut ports = [None, None];
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for v in values {
        let f: Vec<_> = v.split_whitespace().collect();
        if f.len() < 8 {
            continue;
        }
        let Ok(ip) = f[4].parse::<IpAddr>() else {
            continue;
        };
        seen.push(ip);
        if f[7] == "host" {
            if f[2].eq_ignore_ascii_case("udp") {
                ports[ip.is_ipv6() as usize].get_or_insert(f[5]);
            }
            if ips.contains(&ip) {
                out.push(v.to_string())
            }
        } else {
            out.push(format!(
                "{} raddr {} rport 0",
                f[..8].join(" "),
                unspecified(ip)
            ))
        }
    }
    let mut idx = 0;
    for ip in ips {
        if seen.contains(ip) {
            continue;
        }
        if let Some(port) = ports[ip.is_ipv6() as usize] {
            out.push(format!(
                "{} 1 udp {} {ip} {port} typ srflx raddr {} rport 0",
                80000000 + idx,
                1694498815 - (idx << 8),
                unspecified(*ip)
            ));
            idx += 1;
            seen.push(*ip);
        }
    }
    out
}

pub fn answer(local: &str, identity: &Identity, lan: bool, ips: &[IpAddr]) -> Result<Answer, u8> {
    let assertion = identity
        .issue(attribute(local, "a=fingerprint:").ok_or(11)?)
        .map_err(|_| 36)?;
    let ufrag = attribute(local, "a=ice-ufrag:").ok_or(11)?;
    let mut sdp = String::new();
    let mut trickle = Vec::new();
    let mut candidates = Vec::new();
    for line in local.lines() {
        if line.starts_with("m=") {
            sdp.push_str(&format!("a=identity:{assertion}\r\n"))
        }
        if let Some(value) = line.strip_prefix("a=candidate:") {
            if value.split_whitespace().nth(1) == Some("1") {
                candidates.push(value);
            }
            continue;
        }
        if line.starts_with("a=max-message-size:") || line == "a=end-of-candidates" {
            continue;
        }
        if !lan && !ips.is_empty() && line.starts_with("c=") {
            sdp.push_str("c=IN IP4 0.0.0.0\r\n");
            continue;
        }
        sdp.push_str(line);
        sdp.push_str("\r\n");
    }
    sdp.push_str("a=max-message-size:262144\r\n");
    if lan {
        for (i, v) in candidates.iter().enumerate() {
            trickle.push(format!(
                "candidate:{v} generation 0 ufrag {ufrag} network-id {i} network-cost 0"
            ));
        }
    } else {
        let list = if ips.is_empty() {
            candidates.iter().map(|v| v.to_string()).collect()
        } else {
            advertised(&candidates, ips)
        };
        if list.is_empty() {
            return Err(5);
        }
        for v in list {
            sdp.push_str(&format!("a=candidate:{v}\r\n"))
        }
        sdp.push_str("a=end-of-candidates\r\n");
    }
    Ok(Answer { sdp, trickle })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn http_advertisement_keeps_ports_and_hides_local_addresses() {
        let values = [
            "1 1 udp 1024 10.0.0.2 1234 typ host",
            "2 1 udp 512 192.0.2.1 5678 typ relay raddr 10.0.0.2 rport 1234",
        ];
        let out = advertised(&values, &["203.0.113.2".parse().unwrap()]);
        assert_eq!(out.len(), 2);
        assert!(!out.join(" ").contains("10.0.0.2"));
        assert!(out[0].contains("192.0.2.1 5678 typ relay"));
        assert!(out[1].contains("203.0.113.2 1234 typ srflx"));
    }
}
