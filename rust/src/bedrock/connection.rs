//! Shared session driver. Each transport owns its outer framing and delivery.
use super::{disconnect, encryption::Encryption, wire, Session};
use crate::network::PROTOCOL;
use anyhow::{Context, Result};
use std::time::Duration;
use tokio::time::timeout;

// Only process-local sequence numbers, protocol states and fixed reasons.
// Never log HTTP paths, peer addresses, identities, SDP or packet contents.
#[derive(Clone, Copy, Default)]
pub(crate) struct JoinTrace {
    id: u64,
    start: Option<std::time::Instant>,
}
impl JoinTrace {
    pub fn new() -> Self {
        use std::sync::{
            atomic::{AtomicU64, Ordering},
            LazyLock,
        };
        static ENABLED: LazyLock<bool> =
            LazyLock::new(|| std::env::var("AXOLOTL_JOIN_TRACE").as_deref() == Ok("1"));
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if *ENABLED {
            Self {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                start: Some(std::time::Instant::now()),
            }
        } else {
            Self::default()
        }
    }
    pub fn enabled(self) -> bool {
        self.id != 0
    }
    pub fn elapsed_ms(self) -> u128 {
        self.start.map_or(0, |start| start.elapsed().as_millis())
    }
    pub fn event(self, message: std::fmt::Arguments<'_>) {
        if self.enabled() {
            eprintln!("[join #{}] {message}", self.id);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Delivery {
    Queue,
    Receipt,
}

pub trait Transport {
    fn batch_budget(&self) -> usize {
        256 * 1024
    }
    fn trace_receive_timeout(&self, _trace: JoinTrace) {}
    fn pending_bytes(&self) -> Option<usize> {
        None
    }
    async fn recv(&mut self) -> Result<Vec<u8>>;
    async fn transmit(&mut self, data: &[u8], delivery: Delivery) -> Result<()>;
}
struct Link<'a, T> {
    io: &'a mut T,
    cipher: Option<Encryption>,
}
impl<T: Transport> Link<'_, T> {
    async fn recv(&mut self) -> Result<Vec<u8>> {
        let data = self.io.recv().await?;
        match &mut self.cipher {
            Some(c) => c.decrypt(&data),
            None => Ok(data),
        }
    }
    async fn transmit(&mut self, data: &[u8], delivery: Delivery) -> Result<()> {
        match &mut self.cipher {
            Some(c) => self.io.transmit(&c.encrypt(data)?, delivery).await,
            None => self.io.transmit(data, delivery).await,
        }
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.transmit(data, Delivery::Queue).await
    }
    async fn send_with_receipt(&mut self, data: &[u8]) -> Result<()> {
        self.transmit(data, Delivery::Receipt).await
    }
}

// Only report programmer-supplied static reasons. A generic error chain can
// contain URLs, file paths, skin data or pieces of a signed login document.
fn login_reason(error: &anyhow::Error) -> &'static str {
    if let Some(reason) = error.downcast_ref::<&'static str>() {
        return reason;
    }
    if error.is::<tokio::time::error::Elapsed>() {
        "deadline elapsed"
    } else if error.is::<flate2::DecompressError>() {
        "invalid compressed batch"
    } else if error.is::<base64::DecodeError>() {
        "invalid Base64"
    } else if error.is::<serde_json::Error>() {
        "invalid JSON"
    } else if error.is::<openssl::error::ErrorStack>() {
        "key or signature processing failed"
    } else {
        "unclassified protocol or transport error"
    }
}

pub async fn serve(
    session: Session<'_>,
    profile: u8,
    io: &mut impl Transport,
    trace: JoinTrace,
) -> Result<()> {
    // A new authenticated connection may arrive before ICE times out the
    // previous one. Cancellation must also interrupt a blocked pack receipt.
    let (replace, mut replaced) = tokio::sync::watch::channel(());
    session.inbox.lock().unwrap().replace = Some(replace);
    let result = tokio::select! {
        Ok(()) = replaced.changed() => {
            trace.event(format_args!("session replaced by authenticated login"));
            Ok(())
        }
        result = connect(session, trace, profile, io) => result,
    };
    // Dropping connect above releases the reservation and saves the profile
    // before the new session is allowed to load it.
    drop(replaced);
    if let Err(error) = &result {
        trace.event(format_args!(
            "session stopped reason={}",
            login_reason(error)
        ));
    }
    result
}

async fn connect(
    mut session: Session<'_>,
    trace: JoinTrace,
    profile: u8,
    io: &mut impl Transport,
) -> anyhow::Result<()> {
    session.download.set_budget(io.batch_budget());
    let mut channel = Link { io, cipher: None };
    trace.event(format_args!("waiting for NetworkSettings request"));
    let request = timeout(Duration::from_secs(10), channel.recv())
        .await
        .context("NetworkSettings timeout")??;
    let response = settings_response(&request, profile)
        .ok_or_else(|| anyhow::anyhow!("expected settings request"))?;
    if response[0] == 5 {
        trace.event(format_args!(
            "incompatible client protocol, expected {PROTOCOL}"
        ));
        timeout(Duration::from_secs(1), channel.send_with_receipt(&response)).await??;
        return Ok(());
    }
    channel.send(&response).await?;
    trace.event(format_args!(
        "NetworkSettings sent protocol={PROTOCOL} join_ms={}",
        trace.elapsed_ms()
    ));
    let handshake = async {
        // A large resource pack can take longer than the login timeout. Only
        // reset the deadline on transfer progress, never on idle latency pings.
        let window = Duration::from_secs(30);
        let mut deadline = tokio::time::Instant::now() + window;
        while !session.ready() {
            session.login_packet = None;
            let waiting = trace.elapsed_ms();
            let frame = match tokio::time::timeout_at(deadline, channel.recv()).await {
                Ok(result) => result.context("receiving the client batch failed")?,
                Err(_) => {
                    channel.io.trace_receive_timeout(trace);
                    anyhow::bail!("waiting for the next client batch timed out");
                }
            };
            let received = trace.elapsed_ms();
            let before = session.phase;
            let output = session.receive(&frame).await?;
            if session.phase != before {
                let processed = trace.elapsed_ms();
                trace.event(format_args!(
                    "phase={:?} join_ms={processed} wait_ms={} process_ms={}",
                    session.phase,
                    received - waiting,
                    processed - received
                ));
            }
            let progress = output
                .iter()
                .any(|p| matches!(p.0.first(), Some(3 | 6 | 7 | 0x52)));
            if !output.is_empty() {
                channel.send(&wire::encode(&output)?).await?;
            }
            if let Some(cipher) = session.next_cipher.take() {
                channel.cipher = Some(cipher);
            }
            if progress {
                deadline = tokio::time::Instant::now() + window;
            }
            while let Some(data) = session.next_pack_chunk().await? {
                tokio::time::timeout_at(deadline, channel.send_with_receipt(&data)).await??;
                deadline = tokio::time::Instant::now() + window;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    let message = match timeout(Duration::from_secs(900), handshake).await {
        Ok(Ok(())) => return play(session, &mut channel, trace).await,
        Ok(Err(error)) => {
            let transport = match session.transport {
                super::auth::LoginTransport::WebRtc(_) => "NetherNet",
                super::auth::LoginTransport::RakNet => "RakNet",
            };
            let packet = session
                .login_packet
                .map_or_else(|| "none".to_owned(), |id| format!("0x{id:02x}"));
            eprintln!(
                "[login] {transport} phase={:?} packet={packet} reason={}",
                session.phase,
                login_reason(&error)
            );
            "Login failed"
        }
        Err(_) => "Login timed out",
    };
    let data = wire::encode(&[disconnect(message)])?;
    timeout(Duration::from_secs(1), channel.send_with_receipt(&data)).await??;
    Ok(())
}

async fn play(
    mut session: Session<'_>,
    channel: &mut Link<'_, impl Transport>,
    trace: JoinTrace,
) -> anyhow::Result<()> {
    use crate::bedrock::world;
    use tokio::time::{interval, sleep_until, Instant, MissedTickBehavior};
    let start = Instant::now();
    let mut deadline = start + Duration::from_secs(30);
    // PreSpawnPacketHandler uses ordinary ordered writes. Do not wait for a
    // transport receipt between batches or before reading RequestChunkRadius.
    let initial = async {
        channel.send(world::BEFORE).await?;
        let mut start = vec![session.start_game()];
        start.extend(super::mobs::property_definitions());
        channel.send(&wire::encode(&start)?).await?;
        channel.send(world::AFTER).await?;
        channel.send(&wire::encode(&session.initial())?).await
    };
    tokio::time::timeout_at(deadline, initial)
        .await
        .context("initial send timeout")??;
    trace.event(format_args!(
        "initial state queued elapsed_ms={} pending_bytes={} waiting for RequestChunkRadius",
        start.elapsed().as_millis(),
        channel.io.pending_bytes().unwrap_or_default()
    ));
    let mut frames = session.game.simulated.subscribe();
    let mut timer = interval(Duration::from_millis(50));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut received = 0usize;
    let mut radius_at = None;
    let mut spawn_at = None;
    loop {
        let was_playing = session.playing();
        let was_spawned = session.view.spawned();
        let old_radius = session.view.radius();
        let output = tokio::select! {
            _=sleep_until(deadline)=>{
                if !session.playing() {
                    let waiting = if old_radius == 0 {"RequestChunkRadius"} else if was_spawned {"SetLocalPlayerAsInitialized"} else {"terrain"};
                    trace.event(format_args!("spawn timeout waiting for {waiting}"));
                    if let Some(pending) = channel.io.pending_bytes() {
                        trace.event(format_args!("SCTP pending bytes={pending}"));
                    }
                    let data = wire::encode(&[disconnect("Spawn timed out")])?;
                    timeout(Duration::from_secs(1),channel.send_with_receipt(&data)).await
                        .context("disconnect receipt timed out")??;
                } else {
                    trace.event(format_args!("idle timeout"));
                }
                break;
            },
            // During play, sample actors just after physics instead of using
            // two free-running 20 Hz clocks. Keep login and idle links alive
            // even if simulation stalls or the server is embedded without it.
            _=async {
                if was_playing {
                    tokio::select! {
                        _ = frames.changed() => timer.reset_after(Duration::from_millis(100)),
                        _ = timer.tick() => (),
                    }
                } else {
                    timer.tick().await;
                    frames.borrow_and_update();
                }
            }=>{
                received = 0;
                let mut packets = session.tick();
                // Only NetherNet exposes this queue. Leave a congested link,
                // RakNet, and ordinary gameplay on the regular tick budget.
                if !was_spawned && old_radius > 0 && matches!(channel.io.pending_bytes(), Some(0..=2048)) {
                    session.view.prefetch_spawn(&session.game.terrain, &mut packets);
                }
                packets
            },
            frame=channel.recv()=>{
                let frame=frame?;
                received+=frame.len();
                anyhow::ensure!(received<=2*1024*1024,"too much game data");
                let packets=session.receive(&frame).await?;
                if session.playing(){deadline=Instant::now()+Duration::from_secs(60)}
                packets
            }
        };
        if let Some(last) = session.take_final() {
            let data = wire::encode(&[last])?;
            timeout(Duration::from_secs(1), channel.send_with_receipt(&data)).await??;
            break;
        }
        // Many pickups can emit both TakeItemActor and RemoveActor in one tick.
        let budget = channel.io.batch_budget();
        let mut remaining = output.as_slice();
        while !remaining.is_empty() {
            let mut used = 0;
            let mut count = 0;
            for packet in remaining.iter().take(512) {
                let cost = packet.0.len() + 5;
                if count > 0 && used + cost > budget {
                    break;
                }
                used += cost;
                count += 1;
            }
            let (batch, rest) = remaining.split_at(count);
            channel.send(&wire::encode(batch)?).await?;
            remaining = rest;
        }
        if !was_playing {
            if old_radius != session.view.radius() {
                radius_at.get_or_insert_with(Instant::now);
                trace.event(format_args!(
                    "chunk radius={} since_ready_ms={}",
                    session.view.radius(),
                    start.elapsed().as_millis()
                ));
            }
            if !was_spawned && session.view.spawned() {
                spawn_at = Some(Instant::now());
                trace.event(format_args!(
                    "PlayerSpawn sent chunks={} since_radius_ms={}",
                    session.view.sent_count(),
                    radius_at.map_or(0, |t| t.elapsed().as_millis())
                ));
            }
            if session.playing() {
                trace.event(format_args!(
                    "spawn confirmed by client since_ready_ms={} since_spawn_ms={} join_ms={}",
                    start.elapsed().as_millis(),
                    spawn_at.map_or(0, |t| t.elapsed().as_millis()),
                    trace.elapsed_ms()
                ));
            }
        }
    }
    Ok(())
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
    fn login_logs_only_static_reasons() {
        let dynamic = anyhow::Error::msg(String::from("private placeholder"));
        assert_eq!(
            login_reason(&dynamic),
            "unclassified protocol or transport error"
        );
        assert_eq!(
            login_reason(&dynamic.context("profile read failed")),
            "profile read failed"
        );
        let error = super::super::wire::decode(&[42, 1]).unwrap_err();
        assert_eq!(login_reason(&error), "unknown compression");
    }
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
