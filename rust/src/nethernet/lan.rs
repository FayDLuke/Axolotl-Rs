//! UDP LAN discovery, reliable message acknowledgement and trickle ICE signaling.
use super::Hub;
use openssl::{
    hash::MessageDigest,
    memcmp,
    pkey::PKey,
    sha::sha256,
    sign::Signer,
    symm::{decrypt, encrypt, Cipher},
};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, sync::mpsc};

// Fixed application identifier required by NetherNet. Discovery is public,
// independent of the private server key and the signed DTLS identity.
fn key() -> [u8; 32] {
    sha256(&0xdeadbeefu64.to_le_bytes())
}
fn mac(data: &[u8]) -> Option<Vec<u8>> {
    let key = PKey::hmac(&key()).ok()?;
    let mut signer = Signer::new(MessageDigest::sha256(), &key).ok()?;
    signer.update(data).ok()?;
    signer.sign_to_vec().ok()
}
pub(super) fn open(frame: &[u8]) -> Option<Vec<u8>> {
    if frame.len() < 48 || !frame.len().is_multiple_of(16) {
        return None;
    }
    let data = decrypt(Cipher::aes_256_ecb(), &key(), None, &frame[32..]).ok()?;
    memcmp::eq(&mac(&data)?, &frame[..32]).then_some(data)
}
fn seal(data: &[u8]) -> Option<Vec<u8>> {
    let mut frame = mac(data)?;
    frame.extend(encrypt(Cipher::aes_256_ecb(), &key(), None, data).ok()?);
    Some(frame)
}

fn number(data: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(i..i + 8)?.try_into().ok()?))
}
fn packet(kind: u16, id: u64, body: &[u8]) -> Vec<u8> {
    let mut out = ((20 + body.len()) as u16).to_le_bytes().to_vec();
    out.extend(kind.to_le_bytes());
    out.extend(id.to_le_bytes());
    out.extend(u64::from(kind >= 3).to_le_bytes());
    out.extend(body);
    out
}
async fn send(sock: &UdpSocket, addr: SocketAddr, packet: Vec<u8>) {
    if packet.len() <= 65456 {
        if let Some(data) = seal(&packet) {
            let _ = sock.send_to(&data, addr).await;
        }
    }
}
fn data_body(data: &[u8]) -> Vec<u8> {
    let mut body = (data.len() as u32).to_le_bytes().to_vec();
    body.extend(data);
    body
}
fn message(id: u64, to: u64, text: &str) -> Vec<u8> {
    let mut body = to.to_le_bytes().to_vec();
    body.extend(data_body(text.as_bytes()));
    packet(2, id, &body)
}

struct Window {
    high: u64,
    seen: HashSet<u64>,
    last: Instant,
}
impl Window {
    fn accept(&mut self, seq: u64) -> Option<bool> {
        if seq <= self.high.saturating_sub(256) {
            return None;
        }
        self.last = Instant::now();
        if seq > self.high {
            self.high = seq;
            self.seen.retain(|v| *v > seq.saturating_sub(256));
        }
        Some(self.seen.insert(seq))
    }
}
#[derive(Default)]
struct State {
    windows: HashMap<(u64, u64), Window>,
    peers: HashMap<(SocketAddr, u64, u64), mpsc::Sender<String>>,
    rates: HashMap<std::net::IpAddr, usize>,
}
impl State {
    fn unwrap<'a>(
        &mut self,
        data: &'a [u8],
        sender: u64,
        id: u64,
    ) -> Option<(Vec<u8>, Option<&'a [u8]>)> {
        let nonce = number(data, 28)?;
        let seq = number(data, 36)?;
        let inner = data.get(44..)?;
        if sender == 0
            || nonce == 0
            || seq == 0
            || number(data, 12)? != 1
            || inner.get(2..4)? != [2, 0]
            || number(inner, 4)? != sender
            || number(inner, 12)? != 1
            || number(inner, 20)? != id
            || !valid_message(inner)
        {
            return None;
        }
        let key = (sender, nonce);
        if self.windows.len() >= 256 && !self.windows.contains_key(&key) {
            let oldest = *self.windows.iter().min_by_key(|(_, v)| v.last)?.0;
            self.windows.remove(&oldest);
        }
        let fresh = self
            .windows
            .entry(key)
            .or_insert_with(|| Window {
                high: 0,
                seen: HashSet::new(),
                last: Instant::now(),
            })
            .accept(seq)?;
        let mut body = sender.to_le_bytes().to_vec();
        body.extend(nonce.to_le_bytes());
        body.extend(seq.to_le_bytes());
        Some((packet(4, id, &body), fresh.then_some(inner)))
    }

    async fn receive(
        &mut self,
        hub: &Arc<Hub>,
        socket: &Arc<UdpSocket>,
        addr: SocketAddr,
        data: &[u8],
    ) -> Option<()> {
        let id = hub.identity.id;
        let sender = number(data, 4)?;
        if sender == id || number(data, 12)? > 1 {
            return None;
        }
        let kind = u16::from_le_bytes(data[2..4].try_into().ok()?);
        if kind == 0 && data.len() == 20 {
            if self.rates.len() >= 4096 && !self.rates.contains_key(&addr.ip()) {
                return None;
            }
            let count = self.rates.entry(addr.ip()).or_default();
            *count += 1;
            if *count <= 64 {
                let info = hub.info.read().unwrap().encode();
                let mut hex = String::with_capacity(info.len() * 2);
                use std::fmt::Write;
                for b in info {
                    write!(&mut hex, "{b:02x}").ok()?
                }
                send(socket, addr, packet(1, id, &data_body(hex.as_bytes()))).await;
            }
            return Some(());
        }
        if number(data, 20)? != id {
            return None;
        }
        let message_data = match kind {
            2 if valid_message(data) => data,
            3 => {
                let (ack, inner) = self.unwrap(data, sender, id)?;
                send(socket, addr, ack).await;
                inner?
            }
            _ => return None,
        };
        let text = std::str::from_utf8(message_data.get(32..)?).ok()?;
        let mut fields = text.splitn(3, ' ');
        let signal = fields.next()?;
        let cid = fields
            .next()?
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse::<u64>()
            .ok()?;
        let body = fields.next()?;
        let key = (addr, sender, cid);
        match signal {
            "CONNECTREQUEST" => {
                self.peers.retain(|_, p| !p.is_closed());
                if self.peers.len() >= 64 || self.peers.contains_key(&key) {
                    return None;
                }
                let (tx, remote) = mpsc::channel(32);
                let (local, mut candidates) = mpsc::channel(64);
                let ice = super::peer::LanIce { remote, local };
                self.peers.insert(key, tx);
                let (hub, socket, offer) = (hub.clone(), socket.clone(), body.to_owned());
                tokio::spawn(async move {
                    let result = hub
                        .negotiate(
                            addr.ip(),
                            &offer,
                            Some(ice),
                            crate::bedrock::connection::JoinTrace::new(),
                        )
                        .await;
                    let reply = |kind: &str, data: &str| {
                        message(id, sender, &format!("{kind} {cid} {data}"))
                    };
                    match result {
                        Err(code) => {
                            send(&socket, addr, reply("CONNECTERROR", &code.to_string())).await
                        }
                        Ok(answer) => {
                            send(&socket, addr, reply("CONNECTRESPONSE", &answer.sdp)).await;
                            let Some(ufrag) = super::sdp::attribute(&answer.sdp, "a=ice-ufrag:")
                            else {
                                return;
                            };
                            let mut index = 0;
                            for value in answer.trickle {
                                send(&socket, addr, reply("CANDIDATEADD", &value)).await;
                                index += 1;
                            }
                            while let Some(Some(value)) = candidates.recv().await {
                                let v=format!("{value} generation 0 ufrag {ufrag} network-id {index} network-cost 0");
                                send(&socket, addr, reply("CANDIDATEADD", &v)).await;
                                index += 1;
                            }
                        }
                    }
                });
            }
            "CANDIDATEADD" if !body.is_empty() && body.len() <= 2048 => {
                let _ = self.peers.get(&key)?.try_send(body.into());
            }
            "CONNECTERROR" => {
                let _ = self.peers.remove(&key)?.try_send(String::new());
            }
            _ => {}
        }
        Some(())
    }
}
fn valid_message(data: &[u8]) -> bool {
    data.len() >= 32
        && u32::from_le_bytes(data[28..32].try_into().unwrap()) as usize <= data.len() - 32
}

pub async fn listen(socket: UdpSocket, hub: Arc<Hub>) {
    let socket = Arc::new(socket);
    let mut stop = hub.stop.subscribe();
    let mut buf = vec![0; 65535];
    let mut state = State::default();
    let mut cleanup = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _=stop.changed()=>break,
            _=cleanup.tick()=>{
                state.rates.clear();
                state.windows.retain(|_,w|w.last.elapsed()<Duration::from_secs(60));
                state.peers.retain(|_,p|!p.is_closed());
            }
            received=socket.recv_from(&mut buf)=>{
                let Ok((n,addr))=received else{break};
                if let Some(data)=open(&buf[..n]){state.receive(&hub,&socket,addr,&data).await;}
            }
        }
    }
}
#[cfg(test)]
pub(super) async fn test_exchange(
    hub: Arc<Hub>,
    offer: super::sdp::Answer,
) -> anyhow::Result<super::sdp::Answer> {
    let server = UdpSocket::bind("127.0.0.1:0").await?;
    let client = UdpSocket::bind("127.0.0.1:0").await?;
    client.connect(server.local_addr()?).await?;
    tokio::spawn(listen(server, hub.clone()));
    let mut buf = [0; 8192];
    client.send(&seal(&packet(0, 42, &[])).unwrap()).await?;
    let n = client.recv(&mut buf).await?;
    let response = open(&buf[..n]).unwrap();
    assert_eq!(response[2], 1);
    let id = number(&response, 4).unwrap();
    assert_eq!(id, hub.identity.id);
    assert_eq!(&response[24..26], b"07");
    let signal = |text: &str| seal(&message(42, id, text)).unwrap();
    client
        .send(&signal(&format!("CONNECTREQUEST 123 {}", offer.sdp)))
        .await?;
    for v in offer.trickle {
        client
            .send(&signal(&format!("CANDIDATEADD 123 {v}")))
            .await?;
    }
    let mut recv = async || -> anyhow::Result<String> {
        let n = client.recv(&mut buf).await?;
        let p = open(&buf[..n]).unwrap();
        assert_eq!(number(&p, 20), Some(42));
        Ok(String::from_utf8(p[32..].to_vec())?)
    };
    let answer = recv().await?;
    let sdp = answer
        .strip_prefix("CONNECTRESPONSE 123 ")
        .expect(&answer)
        .to_owned();
    let candidate = recv().await?;
    let trickle = vec![candidate
        .strip_prefix("CANDIDATEADD 123 ")
        .unwrap()
        .to_owned()];
    Ok(super::sdp::Answer { sdp, trickle })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_corrupt_frames() {
        let p = packet(0, 7, &[]);
        let mut sealed = seal(&p).unwrap();
        assert_eq!(open(&sealed), Some(p));
        sealed[1] ^= 1;
        assert!(open(&sealed).is_none());
    }
    #[test]
    fn reliable_ack_duplicates_and_out_of_range() {
        let mut inner = message(1, 2, "Ping");
        inner[12] = 1;
        let wrap = |seq: u64| {
            let mut body = 2u64.to_le_bytes().to_vec();
            body.extend(3u64.to_le_bytes());
            body.extend(seq.to_le_bytes());
            body.extend(&inner);
            packet(3, 1, &body)
        };
        let mut state = State::default();
        let p = wrap(257);
        let (ack, first) = state.unwrap(&p, 1, 2).unwrap();
        assert_eq!(first, Some(inner.as_slice()));
        assert_eq!(state.unwrap(&p, 1, 2).unwrap(), (ack, None));
        assert!(state.unwrap(&wrap(1), 1, 2).is_none());
    }
}
