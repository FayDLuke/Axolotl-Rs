//! Shared session driver. Each transport owns its outer framing and delivery.
use super::{disconnect, encryption::Encryption, wire, Session};
use crate::network::PROTOCOL;
use anyhow::{Context, Result};
use std::time::Duration;
use tokio::time::timeout;

pub trait Transport {
    async fn recv(&mut self) -> Result<Vec<u8>>;
    async fn transmit(&mut self, data: &[u8], confirm: bool) -> Result<()>;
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
    async fn transmit(&mut self, data: &[u8], confirm: bool) -> Result<()> {
        match &mut self.cipher {
            Some(c) => self.io.transmit(&c.encrypt(data)?, confirm).await,
            None => self.io.transmit(data, confirm).await,
        }
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.transmit(data, false).await
    }
    async fn send_with_receipt(&mut self, data: &[u8]) -> Result<()> {
        self.transmit(data, true).await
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
    mut session: Session<'_>,
    profile: u8,
    io: &mut impl Transport,
) -> anyhow::Result<()> {
    let mut channel = Link { io, cipher: None };
    let request = timeout(Duration::from_secs(10), channel.recv()).await??;
    let response = settings_response(&request, profile)
        .ok_or_else(|| anyhow::anyhow!("expected settings request"))?;
    if response[0] == 5 {
        timeout(Duration::from_secs(1), channel.send_with_receipt(&response)).await??;
        return Ok(());
    }
    channel.send(&response).await?;
    let handshake = async {
        // A large resource pack can take longer than the login timeout. Only
        // reset the deadline on transfer progress, never on idle latency pings.
        let window = Duration::from_secs(30);
        let mut deadline = tokio::time::Instant::now() + window;
        while !session.ready() {
            session.login_packet = None;
            let frame = tokio::time::timeout_at(deadline, channel.recv())
                .await
                .context("waiting for the next client batch timed out")?
                .context("receiving the client batch failed")?;
            let output = session.receive(&frame).await?;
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
        Ok(Ok(())) => return play(session, &mut channel).await,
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
) -> anyhow::Result<()> {
    use crate::bedrock::world;
    use tokio::time::{interval, sleep_until, Instant, MissedTickBehavior};
    channel.send(world::BEFORE).await?;
    channel
        .send(&wire::encode(&[session.start_game()])?)
        .await?;
    channel.send(world::AFTER).await?;
    channel.send(&wire::encode(&session.initial())?).await?;
    let mut timer = interval(Duration::from_millis(50));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut deadline = Instant::now() + Duration::from_secs(30);
    let mut received = 0usize;
    loop {
        let output = tokio::select! {
            _=sleep_until(deadline)=>break,
            _=timer.tick()=>{received=0; session.tick()},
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
        for batch in output.chunks(512) {
            channel.send(&wire::encode(batch)?).await?;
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
