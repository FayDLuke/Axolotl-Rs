use super::{
    channel::{Channel, RELIABLE, UNRELIABLE},
    sdp::{self, Answer, Offer},
    Hub,
};
use crate::network::PROTOCOL;
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use webrtc::{
    data_channel::RTCDataChannel,
    ice_transport::ice_candidate::RTCIceCandidateInit,
    peer_connection::{
        peer_connection_state::RTCPeerConnectionState as State,
        sdp::session_description::RTCSessionDescription as Sdp, RTCPeerConnection,
    },
};

pub struct LanIce {
    pub remote: mpsc::Receiver<String>,
    pub local: mpsc::Sender<Option<String>>,
}

struct Reservation(Arc<Hub>, IpAddr);
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut pending = self.0.pending.lock().unwrap();
        if let Some(n) = pending.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                pending.remove(&self.1);
            }
        }
    }
}

impl Hub {
    pub async fn negotiate(
        self: &Arc<Self>,
        ip: IpAddr,
        raw: &str,
        lan: Option<LanIce>,
    ) -> Result<Answer, u8> {
        let permit = self.capacity.clone().try_acquire_owned().map_err(|_| 16)?;
        let slot = {
            let mut p = self.pending.lock().unwrap();
            if p.values().sum::<usize>() >= 256 || p.get(&ip).copied().unwrap_or(0) >= 16 {
                return Err(16);
            }
            *p.entry(ip).or_default() += 1;
            Reservation(self.clone(), ip)
        };
        let offer = Offer::parse(raw, self.online)?;
        let pc = self
            .api
            .new_peer_connection(self.rtc.clone())
            .await
            .map_err(|_| 4)?;
        let (reply, rx) = oneshot::channel();
        let hub = self.clone();
        // One owner closes the peer on every exit, including failed ICE and shutdown.
        tokio::spawn(async move {
            let _permit = permit;
            let mut stop = hub.stop.subscribe();
            let mut peer = Peer::new(pc, offer);
            tokio::select! {
                _=stop.changed()=>{},
                _=peer.run(hub,slot,lan,reply)=>{},
            }
            let _ = peer.pc.close().await;
        });
        rx.await.unwrap_or(Err(35))
    }
}

struct Peer {
    pc: RTCPeerConnection,
    offer: Offer,
    channels: mpsc::Receiver<Arc<RTCDataChannel>>,
    closed: mpsc::Receiver<()>,
}
impl Peer {
    fn new(pc: RTCPeerConnection, offer: Offer) -> Self {
        let (opened, channels) = mpsc::channel(2);
        let (end, closed) = mpsc::channel(1);
        let failed = end.clone();
        pc.on_peer_connection_state_change(Box::new(move |s| {
            if matches!(s, State::Failed | State::Closed) {
                let _ = failed.try_send(());
            }
            Box::pin(async {})
        }));
        pc.on_data_channel(Box::new(move |dc| {
            let tx = opened.clone();
            let end = end.clone();
            let weak = Arc::downgrade(&dc);
            dc.on_open(Box::new(move || {
                Box::pin(async move {
                    if let Some(ch) = weak.upgrade() {
                        if tx.try_send(ch).is_err() {
                            let _ = end.try_send(());
                        }
                    }
                })
            }));
            Box::pin(async {})
        }));
        Self {
            pc,
            offer,
            channels,
            closed,
        }
    }

    async fn answer(&self, hub: &Hub, lan: Option<&LanIce>, ip: IpAddr) -> Result<Answer, u8> {
        let offer = Sdp::offer(self.offer.sdp.clone()).map_err(|_| 13)?;
        self.pc
            .set_remote_description(offer)
            .await
            .map_err(|_| 13)?;
        if lan.is_none() {
            if let Some(candidate) = self.offer.signaling_peer(ip) {
                let _ = self
                    .pc
                    .add_ice_candidate(RTCIceCandidateInit {
                        candidate,
                        ..Default::default()
                    })
                    .await;
            }
        }
        let answer = self.pc.create_answer(None).await.map_err(|_| 11)?;
        if let Some(lan) = lan {
            // Signal the answer immediately. LAN candidates follow it individually,
            // even when STUN/TURN gathering is still in progress.
            let tx = lan.local.clone();
            self.pc.on_ice_candidate(Box::new(move |candidate| {
                match candidate {
                    Some(c) => {
                        if let Ok(init) = c.to_json() {
                            let _ = tx.try_send(Some(init.candidate));
                        }
                    }
                    None => {
                        let _ = tx.try_send(None);
                    }
                }
                Box::pin(async {})
            }));
            let local = sdp::answer(&answer.sdp, &hub.identity, true, &[])?;
            self.pc
                .set_local_description(answer)
                .await
                .map_err(|_| 12)?;
            return Ok(local);
        }
        let mut complete = self.pc.gathering_complete_promise().await;
        self.pc
            .set_local_description(answer)
            .await
            .map_err(|_| 12)?;
        complete.recv().await;
        let local = self.pc.local_description().await.ok_or(11)?;
        sdp::answer(&local.sdp, &hub.identity, false, &hub.advertised)
    }

    async fn run(
        &mut self,
        hub: Arc<Hub>,
        slot: Reservation,
        mut lan: Option<LanIce>,
        reply: oneshot::Sender<Result<Answer, u8>>,
    ) {
        let answer = timeout(
            Duration::from_secs(15),
            self.answer(&hub, lan.as_ref(), slot.1),
        )
        .await
        .unwrap_or(Err(5));
        let ok = answer.is_ok();
        if reply.send(answer).is_err() || !ok {
            return;
        }
        let established = async {
            let mut reliable = None;
            let mut unreliable = None;
            while reliable.is_none() || unreliable.is_none() {
                tokio::select! {
                    _=self.closed.recv()=>return None,
                    next=self.channels.recv()=>{
                        let ch=next?;
                        if ch.max_packet_lifetime().is_some(){return None}
                        let (dest,ordered)=match ch.label(){
                            RELIABLE if ch.ordered() && ch.max_retransmits().is_none()=>(&mut reliable,true),
                            UNRELIABLE if !ch.ordered() && ch.max_retransmits()==Some(0)=>(&mut unreliable,false),
                            _=>return None
                        };
                        if dest.is_some(){return None}
                        *dest=Some(Channel::new(ch.detach().await.ok()?,ordered,self.offer.max_segment));
                    },
                    Some(value)=async{lan.as_mut()?.remote.recv().await}, if lan.is_some()=>{
                        if value.is_empty(){return None}
                        if self.offer.candidates<32 && sdp::candidate(&value){
                            self.offer.candidates+=1;
                            let candidate=value.trim_start_matches("a=").to_owned();
                            let _=self.pc.add_ice_candidate(RTCIceCandidateInit{candidate,..Default::default()}).await;
                        }
                    }
                }
            }
            Some((reliable?, unreliable?))
        };
        let Ok(Some((mut reliable, mut unreliable))) =
            timeout(Duration::from_secs(20), established).await
        else {
            return;
        };
        drop(slot);
        drop(lan);
        // A transport identity is only a binding. It never grants a game login.
        let mut session = Session {
            profile: hub.profile,
            _client_key: self.offer.key,
        };
        tokio::select! {
            _=self.closed.recv()=>{},
            _=self.channels.recv()=>{},
            _=timeout(Duration::from_secs(15),session.start(&mut reliable,&mut unreliable))=>{}
        }
    }
}

struct Session {
    profile: u8,
    _client_key: Option<[u8; 32]>,
}
impl Session {
    async fn start(
        &mut self,
        reliable: &mut Channel,
        unreliable: &mut Channel,
    ) -> anyhow::Result<()> {
        // Unreliable packets never enter the ordered Bedrock batch stream.
        let packet = loop {
            tokio::select! {
                packet=reliable.recv()=>break packet?,
                packet=unreliable.recv()=>{packet?;}
            }
        };
        let response = settings_response(&packet, self.profile)
            .ok_or_else(|| anyhow::anyhow!("expected RequestNetworkSettings"))?;
        reliable.send(&response).await?;
        // Login hasn't been ported. Stop at that boundary and never accept a player.
        let _ = timeout(Duration::from_secs(3), reliable.recv()).await;
        Ok(())
    }
}

// Uncompressed Bedrock batch (no RakNet 0xfe prefix). See SessionStartPacketHandler.
fn settings_response(request: &[u8], profile: u8) -> Option<Vec<u8>> {
    let version = u32::from_be_bytes(request.strip_prefix(&[6, 0xc1, 1])?.try_into().ok()?);
    if version != PROTOCOL {
        return Some(vec![5, 2, 0, 0, 0, if version < PROTOCOL { 1 } else { 2 }]);
    }
    // threshold 1, zlib, throttling off, zero throttle threshold/scalar
    let mut response = vec![13, 0x8f, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    response.push(profile);
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_session_start() {
        assert!(settings_response(&[], 1).is_none());
        assert_eq!(
            settings_response(&[6, 193, 1, 0, 0, 8, 210], 1).unwrap(),
            [5, 2, 0, 0, 0, 1]
        );
        assert_eq!(
            settings_response(&[6, 193, 1, 0, 0, 8, 212], 1).unwrap(),
            [5, 2, 0, 0, 0, 2]
        );
    }
}
