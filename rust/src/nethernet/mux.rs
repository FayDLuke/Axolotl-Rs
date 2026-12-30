//! Single-port ICE routing. An outbound connectivity check is only a probe.
//! It must never redirect an established peer's DTLS packets.
use async_trait::async_trait;
use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::{Arc, Mutex, Weak},
};
use tokio::{net::UdpSocket, sync::mpsc};
use webrtc::{
    api::setting_engine::SettingEngine,
    ice::{network_type::NetworkType, udp_mux::UDPMux, udp_network::UDPNetwork},
    stun::{
        attributes::{ATTR_USERNAME, ATTR_USE_CANDIDATE},
        message::{is_message, Message, BINDING_REQUEST, BINDING_SUCCESS},
    },
    util::{Conn, Error, Result},
};

// Both webrtc-ice's candidate reader and dtls's inbound buffer use 8192.
pub(super) const MAX_DATAGRAM: usize = 8192;
type Transaction = (SocketAddr, [u8; 12]);
type Datagram = (Vec<u8>, SocketAddr);

#[derive(Clone, Copy, Default)]
pub(super) struct Counts {
    pub stun: u64,
    pub requests: u64,
    pub nominations: u64,
    pub replies: u64,
    pub successes_sent: u64,
    pub dtls: u64,
    pub large: u64,
    pub dropped: u64,
    pub sent: u64,
    pub max_app_out: usize,
}

struct Slot {
    peer: Arc<Socket>,
    inbound: mpsc::Sender<Datagram>,
    pending: VecDeque<Transaction>,
    counts: Counts,
}

#[derive(Default)]
struct Routes {
    peers: HashMap<String, Slot>,
    selected: HashMap<SocketAddr, String>,
    checks: HashMap<Transaction, String>,
    generation: u64,
    closed: bool,
}

fn stun(data: &[u8]) -> Option<Message> {
    let mut msg = Message::new();
    msg.unmarshal_binary(data).ok()?;
    Some(msg)
}

impl Routes {
    fn incoming(&mut self, data: &[u8], addr: SocketAddr) -> Option<()> {
        let control = is_message(data);
        let slot = if control {
            let msg = stun(data)?;
            if msg.typ == BINDING_REQUEST {
                // The ICE agent still verifies credentials and integrity.
                let name = msg.get(ATTR_USERNAME).ok()?;
                let (local, _) = std::str::from_utf8(&name).ok()?.split_once(':')?;
                let slot = self.peers.get_mut(local)?;
                slot.counts.requests += 1;
                slot.counts.nominations += u64::from(msg.contains(ATTR_USE_CANDIDATE));
                slot
            } else {
                let key = self.checks.get(&(addr, msg.transaction_id.0))?;
                let slot = self.peers.get_mut(key)?;
                slot.counts.replies += u64::from(msg.typ == BINDING_SUCCESS);
                slot
            }
        } else {
            if data.len() < 13 || !matches!(data.first(), Some(20..=63)) {
                return None;
            }
            self.peers.get_mut(self.selected.get(&addr)?)?
        };
        if control {
            slot.counts.stun += 1;
        } else {
            slot.counts.dtls += 1;
            slot.counts.large += u64::from(data.len() > 1500);
        }
        // A slow peer cannot block the socket shared by all peers.
        if data.len() > MAX_DATAGRAM || slot.inbound.try_send((data.to_vec(), addr)).is_err() {
            slot.counts.dropped += 1;
        }
        Some(())
    }

    fn outgoing(&mut self, peer: &Socket, data: &[u8], addr: SocketAddr) -> Result<()> {
        let slot = self
            .peers
            .get_mut(&peer.key)
            .filter(|s| s.peer.generation == peer.generation)
            .ok_or(Error::ErrUseClosedNetworkConn)?;
        if is_message(data) {
            let msg = stun(data).ok_or(Error::ErrBufferShort)?;
            if msg.typ == BINDING_REQUEST {
                // Replies have no USERNAME. Retain a bounded set of recent
                // outgoing transactions, including simultaneous ICE checks.
                let id = (addr, msg.transaction_id.0);
                if !self.checks.contains_key(&id) {
                    if slot.pending.len() == 128 {
                        self.checks.remove(&slot.pending.pop_front().unwrap());
                    }
                    slot.pending.push_back(id);
                    self.checks.insert(id, peer.key.clone());
                }
                return Ok(());
            }
            if msg.typ != BINDING_SUCCESS {
                return Ok(());
            }
            slot.counts.successes_sent += 1;
        } else {
            slot.counts.sent += 1;
            if data.first() == Some(&23) {
                // DTLS application data
                slot.counts.max_app_out = slot.counts.max_app_out.max(data.len());
            }
        }
        // Bind on an ICE-verified request (outbound success) or the first
        // local DTLS write on an ICE-selected pair. Late checks from an older
        // session must not undo a successful rejoin from the same NAT port.
        if self
            .selected
            .get(&addr)
            .and_then(|key| self.peers.get(key))
            .is_none_or(|old| old.peer.generation < peer.generation)
        {
            self.selected.insert(addr, peer.key.clone());
        }
        Ok(())
    }

    fn remove(&mut self, key: &str) {
        if let Some(slot) = self.peers.remove(key) {
            self.selected.retain(|_, k| k != key);
            for tx in slot.pending {
                self.checks.remove(&tx);
            }
        }
    }
}

pub(super) struct Mux {
    udp: Arc<UdpSocket>,
    routes: Mutex<Routes>,
    stop: tokio::sync::watch::Sender<()>,
}

impl Mux {
    pub fn new(udp: UdpSocket) -> Arc<Self> {
        let (stop, mut stopped) = tokio::sync::watch::channel(());
        let udp = Arc::new(udp);
        let mux = Arc::new(Self {
            udp: udp.clone(),
            routes: Mutex::default(),
            stop,
        });
        let weak = Arc::downgrade(&mux);
        tokio::spawn(async move {
            let mut buf = [0u8; MAX_DATAGRAM + 1];
            loop {
                tokio::select! {
                    _ = stopped.changed() => break,
                    packet = udp.recv_from(&mut buf) => match packet {
                        Ok((n, addr)) => {
                            let Some(mux) = weak.upgrade() else { break };
                            mux.routes.lock().unwrap().incoming(&buf[..n], addr);
                        }
                        // UDP errors from a previous send can surface here.
                        // Avoid a tight loop without killing all other sessions.
                        Err(_) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    },
                }
            }
        });
        mux
    }

    pub fn configure_ice(self: &Arc<Self>, engine: &mut SettingEngine) -> std::io::Result<()> {
        // webrtc-ice starts one reader per local candidate on the SAME
        // mux connection. A UDP6 reader consuming a UDP4 datagram fails
        // the remote candidate lookup before it reaches DTLS (and vice versa).
        // Restrict gathering at the source, before SDP advertisement.
        let network = match self.udp.local_addr()? {
            SocketAddr::V4(_) => NetworkType::Udp4,
            SocketAddr::V6(_) => NetworkType::Udp6,
        };
        engine.set_network_types(vec![network]);
        engine.set_udp_network(UDPNetwork::Muxed(self.clone()));
        Ok(())
    }

    pub fn counts(&self, key: &str) -> Option<Counts> {
        self.routes.lock().unwrap().peers.get(key).map(|s| s.counts)
    }
}

#[async_trait]
impl UDPMux for Mux {
    async fn close(&self) -> Result<()> {
        *self.routes.lock().unwrap() = Routes {
            closed: true,
            ..Default::default()
        };
        self.stop.send_replace(());
        Ok(())
    }

    async fn get_conn(self: Arc<Self>, key: &str) -> Result<Arc<dyn Conn + Send + Sync>> {
        let mut routes = self.routes.lock().unwrap();
        if routes.closed {
            return Err(Error::ErrUseClosedNetworkConn);
        }
        if let Some(slot) = routes.peers.get(key) {
            return Ok(slot.peer.clone());
        }
        let (inbound, rx) = mpsc::channel(512);
        routes.generation += 1;
        let peer = Arc::new(Socket {
            mux: Arc::downgrade(&self),
            key: key.to_owned(),
            generation: routes.generation,
            rx: tokio::sync::Mutex::new(rx),
        });
        routes.peers.insert(
            key.to_owned(),
            Slot {
                peer: peer.clone(),
                inbound,
                pending: VecDeque::new(),
                counts: Counts::default(),
            },
        );
        Ok(peer)
    }

    async fn remove_conn_by_ufrag(&self, key: &str) {
        self.routes.lock().unwrap().remove(key);
    }
}

struct Socket {
    mux: Weak<Mux>,
    key: String,
    generation: u64,
    rx: tokio::sync::Mutex<mpsc::Receiver<Datagram>>,
}

impl Socket {
    fn shared(&self) -> Result<Arc<Mux>> {
        self.mux.upgrade().ok_or(Error::ErrUseClosedNetworkConn)
    }
}

#[async_trait]
impl Conn for Socket {
    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr)> {
        let (data, addr) = self
            .rx
            .lock()
            .await
            .recv()
            .await
            .ok_or(Error::ErrUseClosedNetworkConn)?;
        buf.get_mut(..data.len())
            .ok_or(Error::ErrBufferShort)?
            .copy_from_slice(&data);
        Ok((data.len(), addr))
    }

    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> Result<usize> {
        let mux = self.shared()?;
        mux.routes.lock().unwrap().outgoing(self, buf, addr)?;
        Ok(mux.udp.send_to(buf, addr).await?)
    }

    fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.shared()?.udp.local_addr()?)
    }
    async fn close(&self) -> Result<()> {
        if let Some(mux) = self.mux.upgrade() {
            let mut routes = mux.routes.lock().unwrap();
            if routes
                .peers
                .get(&self.key)
                .is_some_and(|s| s.peer.generation == self.generation)
            {
                routes.remove(&self.key);
            }
        }
        Ok(())
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        None
    }
    async fn connect(&self, _: SocketAddr) -> Result<()> {
        Err(Error::ErrNoRemAddr)
    }
    async fn recv(&self, _: &mut [u8]) -> Result<usize> {
        Err(Error::ErrNoRemAddr)
    }
    async fn send(&self, _: &[u8]) -> Result<usize> {
        Err(Error::ErrNoRemAddr)
    }
    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webrtc::stun::message::MessageType;

    fn message(kind: MessageType, name: &[u8], id: u8) -> Vec<u8> {
        let mut m = Message::new();
        m.typ = kind;
        m.transaction_id.0 = [id; 12];
        m.write_header();
        if !name.is_empty() {
            m.add(ATTR_USERNAME, name);
        }
        m.raw
    }

    fn register(routes: &mut Routes, key: &str) -> Arc<Socket> {
        routes.generation += 1;
        let (inbound, rx) = mpsc::channel(4);
        let peer = Arc::new(Socket {
            mux: Weak::new(),
            key: key.into(),
            generation: routes.generation,
            rx: tokio::sync::Mutex::new(rx),
        });
        routes.peers.insert(
            key.into(),
            Slot {
                peer: peer.clone(),
                inbound,
                pending: VecDeque::new(),
                counts: Counts::default(),
            },
        );
        peer
    }

    #[test]
    fn simultaneous_ice_checks_do_not_steal_dtls() {
        let mut r = Routes::default();
        let a = register(&mut r, "a");
        let b = register(&mut r, "b");
        let addr = "127.0.0.1:1200".parse().unwrap();
        let reply = message(BINDING_SUCCESS, b"", 1);
        r.outgoing(&a, &reply, addr).unwrap();
        r.outgoing(&b, &message(BINDING_REQUEST, b"remote:b", 2), addr)
            .unwrap();
        r.incoming(&message(BINDING_SUCCESS, b"", 2), addr).unwrap();
        r.incoming(&message(BINDING_REQUEST, b"b:remote", 3), addr)
            .unwrap();
        let counts = r.peers["b"].counts;
        assert_eq!(counts.stun, 2);
        assert_eq!((counts.requests, counts.replies), (1, 1));
        assert_eq!((counts.nominations, counts.successes_sent), (0, 0));
        let mut nomination = stun(&message(BINDING_REQUEST, b"b:remote", 4)).unwrap();
        nomination.add(ATTR_USE_CANDIDATE, &[]);
        r.incoming(&nomination.raw, addr).unwrap();
        assert_eq!(r.peers["b"].counts.nominations, 1);
        r.incoming(&[23; 69], addr).unwrap();
        assert_eq!(r.peers["a"].counts.dtls, 1);
        // Only a verified request causes the local ICE agent to send success.
        r.outgoing(&b, &message(BINDING_SUCCESS, b"", 3), addr)
            .unwrap();
        assert_eq!(r.peers["b"].counts.successes_sent, 1);
        r.outgoing(&a, &reply, addr).unwrap();
        r.remove("a");
        r.incoming(&[23; 2400], addr).unwrap();
        assert_eq!(r.peers["b"].counts.large, 1);
        r.remove("b");
        assert!(r.selected.is_empty() && r.checks.is_empty());
        assert!(r.incoming(&[23; 69], addr).is_none());
    }

    #[test]
    fn bounded_queues_drop_oversize_and_expire_transactions() {
        let mut r = Routes::default();
        let a = register(&mut r, "a");
        let addr = "127.0.0.1:1300".parse().unwrap();
        for n in 0..160 {
            r.outgoing(&a, &message(BINDING_REQUEST, b"peer:a", n), addr)
                .unwrap();
        }
        assert_eq!(r.checks.len(), 128);
        assert!(r
            .incoming(&message(BINDING_SUCCESS, b"", 0), addr)
            .is_none());
        r.outgoing(&a, &message(BINDING_SUCCESS, b"", 1), addr)
            .unwrap();
        r.incoming(&[23; MAX_DATAGRAM + 1], addr).unwrap();
        for _ in 0..5 {
            r.incoming(&[23; 13], addr).unwrap();
        }
        assert_eq!(r.peers["a"].counts.dropped, 2);
        r.remove("a");
        assert!(r.checks.is_empty());
        assert!(r.outgoing(&a, &[23; 13], addr).is_err());
    }
}
