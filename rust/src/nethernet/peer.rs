use super::{
    channel::{Channel, RELIABLE, UNRELIABLE},
    sdp::{self, Answer, Offer},
    Hub,
};
use crate::bedrock::{
    connection::{serve, JoinTrace},
    metrics::{Metrics, Traffic},
    Session,
};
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
        trace: JoinTrace,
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
            let mut peer = Peer::new(pc, offer, trace);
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
    trace: JoinTrace,
    pc: RTCPeerConnection,
    offer: Offer,
    channels: mpsc::Receiver<Arc<RTCDataChannel>>,
    closed: mpsc::Receiver<()>,
}
impl Peer {
    fn new(pc: RTCPeerConnection, offer: Offer, trace: JoinTrace) -> Self {
        let (opened, channels) = mpsc::channel(2);
        let (end, closed) = mpsc::channel(1);
        let failed = end.clone();
        pc.on_peer_connection_state_change(Box::new(move |s| {
            trace.event(format_args!(
                "WebRTC state={s:?} join_ms={}",
                trace.elapsed_ms()
            ));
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
            trace,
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
        if self.trace.enabled() {
            let [v4, v6] = sdp::local_hosts(&local.sdp);
            self.trace.event(format_args!(
                "ICE local hosts v4={v4} v6={v6} mux={}",
                hub.mux.is_some()
            ));
        }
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
        let trace = self.trace;
        trace.event(format_args!(
            "SDP answer ready, waiting for WebRTC channels join_ms={}",
            trace.elapsed_ms()
        ));
        let route = if trace.enabled() && hub.mux.is_some() {
            self.pc
                .local_description()
                .await
                .and_then(|s| sdp::attribute(&s.sdp, "a=ice-ufrag:").map(str::to_owned))
        } else {
            None
        };
        let trace_udp = || {
            if let Some(c) = route
                .as_deref()
                .and_then(|key| hub.mux.as_ref()?.counts(key))
            {
                trace.event(format_args!(
                    "UDP totals stun_in={} dtls_in={} dtls_out={} over_1500={} dropped={} max_app_out={}",
                    c.stun, c.dtls, c.sent, c.large, c.dropped, c.max_app_out
                ));
                if c.dtls == 0 {
                    trace.event(format_args!(
                        "ICE checks requests_in={} use_candidate_in={} success_in={} success_out={}",
                        c.requests, c.nominations, c.replies, c.successes_sent
                    ));
                }
            }
        };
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
                        *dest=Some(Channel::new(ch.detach().await.ok()?,ordered,self.offer.max_segment,hub.mtu));
                        trace.event(format_args!("channel open reliable={ordered} join_ms={}",trace.elapsed_ms()));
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
        let (mut reliable, mut unreliable) =
            match timeout(Duration::from_secs(20), established).await {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    trace.event(format_args!(
                        "channel establishment failed join_ms={}",
                        trace.elapsed_ms()
                    ));
                    trace_udp();
                    return;
                }
                Err(_) => {
                    trace.event(format_args!(
                        "WebRTC channel timeout join_ms={} ice={:?} dtls={:?} sctp={:?}",
                        trace.elapsed_ms(),
                        self.pc.ice_connection_state(),
                        self.pc.sctp().transport().state(),
                        self.pc.sctp().state()
                    ));
                    trace_udp();
                    return;
                }
            };
        trace.event(format_args!(
            "both data channels open, reliable segment target={} bytes join_ms={}",
            reliable.segment_target(),
            trace.elapsed_ms()
        ));
        let ip = slot.1;
        drop(slot);
        drop(lan);
        let session = Session::new(&hub.game, ip, self.offer.key);
        let mut previous = Traffic::default();
        let mut sample = tokio::time::interval(Duration::from_secs(1));
        sample.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let monitor = trace.enabled().then(|| reliable.send_monitor());
        trace_udp();
        let mut stall = SendStall::default();
        let serving = serve(session, hub.profile, &mut reliable, trace);
        tokio::pin!(serving);
        loop {
            tokio::select! {
                _=self.closed.recv()=>{trace.event(format_args!("peer closed"));break},
                _=self.channels.recv()=>{trace.event(format_args!("unexpected data channel"));break},
                frame=unreliable.recv()=>if let Err(err) = frame {
                    // Only expose fixed categories. Transport errors can contain peer details.
                    let reason = if err.is::<webrtc::data::Error>() {
                        "read error"
                    } else {
                        "closed or invalid frame"
                    };
                    trace.event(format_args!("unreliable channel {reason} join_ms={}",trace.elapsed_ms()));
                    break
                },
                _=&mut serving=>break,
                _=sample.tick()=>{
                    account(&self.pc,&hub.game.metrics,&mut previous).await;
                    if let Some(ch) = &monitor {
                        if let Some((seconds, traffic)) = stall.sample(ch.bytes_sent(), ch.buffered_amount(), previous) {
                            trace.event(format_args!(
                                "SCTP stalled seconds={seconds} pending bytes={} ICE sent={} received={} state={:?} SCTP={:?}",
                                ch.buffered_amount(), traffic.sent, traffic.received,
                                self.pc.ice_connection_state(), self.pc.sctp().state()
                            ));
                            trace_udp();
                        }
                    }
                },
            }
        }
        trace_udp();
        account(&self.pc, &hub.game.metrics, &mut previous).await;
    }
}

// Compare both counters: a steady queue with new writes is still making
// progress. ICE totals include control traffic, not just SCTP acknowledgements.
#[derive(Default)]
struct SendStall {
    last: (usize, usize),
    since: Option<tokio::time::Instant>,
    baseline: Traffic,
    next_report: u64,
}

impl SendStall {
    fn sample(&mut self, sent: usize, pending: usize, traffic: Traffic) -> Option<(u64, Traffic)> {
        let now = tokio::time::Instant::now();
        if pending == 0 || self.last != (sent, pending) {
            self.last = (sent, pending);
            self.since = (pending != 0).then_some(now);
            self.baseline = traffic;
            self.next_report = 2;
            return None;
        }
        let seconds = now.duration_since(self.since?).as_secs();
        if seconds < self.next_report {
            return None;
        }
        self.next_report = seconds + 5;
        let mut baseline = self.baseline;
        Some((seconds, baseline.delta(traffic)))
    }
}

// The transport and SCTP reports share the same ICE byte counters. Only
// consume one report and add the change since the last sample of this peer.
async fn account(pc: &RTCPeerConnection, metrics: &Metrics, previous: &mut Traffic) {
    use webrtc::stats::StatsReportType;
    for report in pc.get_stats().await.reports.values() {
        if let StatsReportType::SCTPTransport(s) = report {
            metrics.record(previous.delta(Traffic {
                sent: s.bytes_sent as u64,
                received: s.bytes_received as u64,
            }));
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_stalls_only_while_the_same_bytes_remain_pending() {
        let mut stall = SendStall::default();
        let start = Traffic {
            sent: 4096,
            received: 1024,
        };
        let later = Traffic {
            sent: 4921,
            received: 1089,
        };
        assert!(stall.sample(3040, 2280, start).is_none());
        stall.since = Some(tokio::time::Instant::now() - Duration::from_secs(3));
        let (_, delta) = stall.sample(3040, 2280, later).unwrap();
        assert_eq!(
            delta,
            Traffic {
                sent: 825,
                received: 65
            }
        );
        assert!(stall.sample(3040, 2280, later).is_none());
        // A new write replaces a received frame, keeping the same byte count.
        assert!(stall.sample(3800, 2280, later).is_none());
        assert_eq!(stall.next_report, 2);
        assert!(stall.sample(3800, 0, later).is_none());
        assert!(stall.since.is_none());
    }
}
