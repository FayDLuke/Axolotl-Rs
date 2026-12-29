//! RakLibInterface transport adapter. Discovery and Query retain their existing
//! server metadata. Only session traffic goes to the RakNet protocol driver.
use crate::{
    bedrock::{
        connection::{serve, Delivery, Transport},
        Game, Session,
    },
    Cache,
};
use acacia_raknet::{
    wire::{
        datagram::{self, Frame, FLAG_ACK, FLAG_NACK, FLAG_VALID},
        offline, Reader,
    },
    Reliability, Server, ServerConfig, ServerEvent,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::MissedTickBehavior,
};

const MAX_PEERS: usize = 256;
const MAX_FLIGHT: usize = 4096;

struct Outgoing {
    peer: SocketAddr,
    generation: u64,
    data: Option<Bytes>,
    receipt: Option<oneshot::Sender<()>>,
}
struct Channel {
    peer: SocketAddr,
    generation: u64,
    rx: mpsc::Receiver<Bytes>,
    tx: mpsc::Sender<Outgoing>,
}
impl Transport for Channel {
    async fn recv(&mut self) -> Result<Vec<u8>> {
        let data = self.rx.recv().await.context("RakNet peer closed")?;
        Ok(data[1..].to_vec())
    }
    async fn transmit(&mut self, data: &[u8], delivery: Delivery) -> Result<()> {
        let mut payload = Vec::with_capacity(1 + data.len());
        payload.push(0xfe);
        payload.extend(data);
        let (receipt, wait) = if matches!(delivery, Delivery::Receipt) {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        self.tx
            .send(Outgoing {
                peer: self.peer,
                generation: self.generation,
                data: Some(payload.into()),
                receipt,
            })
            .await
            .context("RakNet socket stopped")?;
        if let Some(wait) = wait {
            wait.await?;
        }
        Ok(())
    }
}

// Reliable frame indices survive retransmission in a new datagram. The game
// writer waits at each receipt, so no newer game frames can cross the barrier.
#[derive(Default)]
struct Flight {
    frames: HashMap<u32, u32>,
    sent: BTreeMap<u32, Vec<u32>>,
    receipt: Option<oneshot::Sender<()>>,
}
impl Flight {
    fn observe(&mut self, packet: &Bytes) -> Result<()> {
        if packet[0] & (FLAG_VALID | FLAG_NACK | FLAG_ACK) != FLAG_VALID {
            return Ok(());
        }
        let mut r = Reader::new(packet);
        r.u8()?;
        let seq = r.u24_le()?;
        while r.remaining() > 0 {
            let frame = Frame::decode(&mut r, packet)?;
            if !frame.reliability.is_ordered() {
                continue;
            }
            let index = frame.reliable_index;
            if let Some(old) = self.frames.insert(index, seq) {
                if let Some(entries) = self.sent.get_mut(&old) {
                    entries.retain(|&x| x != index);
                    if entries.is_empty() {
                        self.sent.remove(&old);
                    }
                }
            }
            self.sent.entry(seq).or_default().push(index);
        }
        anyhow::ensure!(self.frames.len() <= MAX_FLIGHT, "RakNet send backlog");
        Ok(())
    }
    fn acknowledge(&mut self, data: &[u8]) {
        if data[0] & (FLAG_VALID | FLAG_ACK) != FLAG_VALID | FLAG_ACK {
            return;
        }
        let ok = datagram::decode_acks(data, |lo, hi| {
            if lo > hi {
                return;
            }
            while let Some((&seq, _)) = self.sent.range(lo..=hi).next() {
                for i in self.sent.remove(&seq).unwrap() {
                    self.frames.remove(&i);
                }
            }
        })
        .is_ok();
        if ok && self.frames.is_empty() {
            if let Some(tx) = self.receipt.take() {
                let _ = tx.send(());
            }
        }
    }
}

struct Peer {
    generation: u64,
    task: JoinHandle<()>,
    tx: mpsc::Sender<Bytes>,
    flight: Flight,
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort()
    }
}
struct Driver {
    server: Server,
    peers: HashMap<SocketAddr, Peer>,
    pending: HashMap<SocketAddr, Instant>,
    generation: u64,
    game: Arc<Game>,
    outgoing: mpsc::Sender<Outgoing>,
}
impl Driver {
    fn handle(&mut self, from: SocketAddr, packet: &[u8], now: Instant) {
        match packet[0] {
            offline::ID_OPEN_CONNECTION_REQUEST_1 => {}
            offline::ID_OPEN_CONNECTION_REQUEST_2 => {
                let Ok((mtu, _)) = offline::parse_request_2(packet) else {
                    return;
                };
                if mtu < 576
                    || (!self.pending.contains_key(&from)
                        && !self.peers.contains_key(&from)
                        && self.pending.len() + self.peers.len() >= MAX_PEERS)
                {
                    return;
                }
                self.pending.insert(from, now);
            }
            id if id & FLAG_VALID != 0 => {
                if let Some(peer) = self.peers.get_mut(&from) {
                    peer.flight.acknowledge(packet);
                } else if !self.pending.contains_key(&from) {
                    return;
                }
            }
            _ => return,
        }
        self.server
            .handle_datagram(now, from, Bytes::copy_from_slice(packet));
    }
    fn expire(&mut self, now: Instant) {
        self.server.handle_timeout(now);
        self.pending.retain(|&peer, start| {
            if now.duration_since(*start) < Duration::from_secs(10) {
                return true;
            }
            self.server.close(peer, now);
            false
        });
    }
    fn dispatch(&mut self, now: Instant) {
        while let Some(event) = self.server.poll_event() {
            match event {
                ServerEvent::Connected(peer) => {
                    self.pending.remove(&peer);
                    self.generation += 1;
                    let generation = self.generation;
                    let (tx, rx) = mpsc::channel(32);
                    let sender = self.outgoing.clone();
                    let game = self.game.clone();
                    let task = tokio::spawn(async move {
                        let mut channel = Channel {
                            peer,
                            generation,
                            rx,
                            tx: sender,
                        };
                        let session = Session::raknet(&game, peer.ip());
                        let _ = serve(
                            session,
                            1,
                            &mut channel,
                            crate::bedrock::connection::JoinTrace::new(),
                        )
                        .await;
                        let _ = channel
                            .tx
                            .send(Outgoing {
                                peer,
                                generation,
                                data: None,
                                receipt: None,
                            })
                            .await;
                    });
                    self.peers.insert(
                        peer,
                        Peer {
                            generation,
                            tx,
                            task,
                            flight: Default::default(),
                        },
                    );
                }
                ServerEvent::Message(peer, data) => {
                    if data.first() == Some(&0xfe)
                        && self
                            .peers
                            .get(&peer)
                            .is_some_and(|p| p.tx.try_send(data).is_err())
                    {
                        self.close(peer, now)
                    }
                }
                ServerEvent::Disconnected(peer, _) => {
                    self.peers.remove(&peer);
                }
            }
        }
    }
    fn close(&mut self, peer: SocketAddr, now: Instant) {
        self.peers.remove(&peer);
        self.pending.remove(&peer);
        self.server.close(peer, now);
    }
    fn send(&mut self, msg: Outgoing, now: Instant) {
        let Some(peer) = self.peers.get_mut(&msg.peer) else {
            return;
        };
        if peer.generation != msg.generation {
            return;
        }
        if let Some(data) = msg.data {
            if self
                .server
                .send(msg.peer, data, Reliability::ReliableOrdered)
            {
                peer.flight.receipt = msg.receipt;
                return;
            }
        }
        self.close(msg.peer, now);
    }
    async fn flush(&mut self, socket: &UdpSocket) {
        let now = Instant::now();
        while let Some((to, data)) = self.server.poll_transmit(now) {
            if self
                .peers
                .get_mut(&to)
                .is_some_and(|p| p.flight.observe(&data).is_err())
            {
                self.close(to, now);
                continue;
            }
            let _ = socket.send_to(&data, to).await;
        }
    }
}

pub async fn listen(
    socket: UdpSocket,
    game: Arc<Game>,
    id: u64,
    cache: Cache,
    secret: [u8; 16],
    mtu: Option<u16>,
) -> Result<()> {
    let mut buf = vec![0u8; 65535];
    let (tx, mut rx) = mpsc::channel(128);
    let mut config = ServerConfig::new(id, String::new());
    let enabled = mtu.is_some();
    if let Some(limit) = mtu {
        config.max_mtu = limit
    }
    let mut driver = Driver {
        server: Server::new(config, Instant::now()),
        peers: HashMap::new(),
        pending: HashMap::new(),
        generation: 0,
        game,
        outgoing: tx,
    };
    let mut timer = tokio::time::interval(Duration::from_millis(10));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            received=socket.recv_from(&mut buf)=>{
                let (size,peer)=received?;
                if size==0{continue}
                let packet=&buf[..size];
                if packet.starts_with(b"\xfe\xfd") || enabled && matches!(packet[0],1|2) {
                    let reply=cache.read().unwrap().reply(packet,peer.ip(),&secret);
                    if let Some(data)=reply{let _=socket.send_to(&data,peer).await;}
                    continue
                }
                if !enabled{continue}
                driver.handle(peer,packet,Instant::now());
            }
            Some(msg)=rx.recv()=>driver.send(msg,Instant::now()),
            _=timer.tick(), if !driver.pending.is_empty() || !driver.peers.is_empty()=>driver.expire(Instant::now()),
        }
        driver.dispatch(Instant::now());
        driver.flush(&socket).await;
    }
}

#[cfg(test)]
mod tests;
