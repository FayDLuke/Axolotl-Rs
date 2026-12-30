use crate::bedrock::connection::{Delivery, JoinTrace, Transport};
use anyhow::{ensure, Result};
use bytes::Bytes;
use std::sync::Arc;
use tokio::sync::Notify;
use webrtc::data::data_channel::DataChannel;

pub const RELIABLE: &str = "ReliableDataChannel";
pub const UNRELIABLE: &str = "UnreliableDataChannel";
const MAX_PAYLOAD: usize = 256 * 9999;
const MAX_SEGMENTS: usize = 255;
// With an 896-byte target the first two registry writes produced 945-byte
// UDP datagrams, larger than the preceding shapes and StartGame writes.
// Keep headroom on constrained paths for the whole session, including packs.
const RELIABLE_PAYLOAD: usize = 768;
// Two pairs let delayed-ACK peers recover after a lost window tail.
// With just two writes, a reduced SCTP congestion window can serialize the
// pair and leave each second write waiting for a retransmission timeout.
const SPAWN_WINDOW: usize = 4;
const SPAWN_SPACING: std::time::Duration = std::time::Duration::from_millis(25);

// webrtc-rs receive_mtu does not change its SCTP sender. Leave room for
// IPv6/UDP, DTLS, one SCTP DATA chunk (including padding) and our countdown.
// This is a target, not a datagram cap: SCTP may bundle several small writes.
const OVERHEAD: usize = 128 + 1;
fn segment_size(len: usize, target: usize, remote: usize) -> Result<usize> {
    ensure!(len > 0 && target > 0, "empty NetherNet message or segment");
    // For very large batches preserve the 255-fragment limit without ever
    // exceeding the remote peer's negotiated maximum.
    let limit = target.min(remote).max(len.div_ceil(MAX_SEGMENTS));
    ensure!(limit <= remote, "too many fragments");
    // Spread the tail across all fragments to avoid a short final write
    // being bundled with the next batch's full-size first fragment.
    Ok(len.div_ceil(len.div_ceil(limit)))
}

#[derive(Default)]
struct Assembler {
    buffer: Vec<u8>,
    expected: Option<u8>,
}
impl Assembler {
    fn accept(&mut self, segment: &[u8], reliable: bool) -> Result<Option<Vec<u8>>> {
        if segment.len() < 2
            || (!reliable && segment[0] != 0)
            || self.expected.is_some_and(|n| n != segment[0])
            || self.buffer.len() + segment.len() - 1 > MAX_PAYLOAD
        {
            *self = Self::default();
            anyhow::bail!("invalid NetherNet segment")
        }
        self.buffer.extend_from_slice(&segment[1..]);
        self.expected = segment[0].checked_sub(1);
        Ok(self
            .expected
            .is_none()
            .then(|| std::mem::take(&mut self.buffer)))
    }
}
pub struct Channel {
    inner: Arc<DataChannel>,
    drained: Arc<Notify>,
    reliable: bool,
    limit: usize,
    target: usize,
    assembler: Assembler,
    buf: Vec<u8>,
}
impl Channel {
    pub fn new(inner: Arc<DataChannel>, reliable: bool, limit: usize, mtu: usize) -> Self {
        let drained = Arc::new(Notify::new());
        let notify = drained.clone();
        inner.set_buffered_amount_low_threshold(0);
        inner.on_buffered_amount_low(Box::new(move || {
            notify.notify_one();
            Box::pin(async {})
        }));
        let limit = limit.min(u16::MAX as usize - 1);
        Self {
            inner,
            drained,
            reliable,
            // Non-detached webrtc-rs peers have a 65535 byte receive buffer
            // even when the negotiated SCTP maximum is larger. Count the header.
            limit,
            target: limit.min(mtu - OVERHEAD).min(RELIABLE_PAYLOAD),
            assembler: Assembler::default(),
            buf: vec![0; 262144],
        }
    }
    pub fn segment_target(&self) -> usize {
        self.target
    }
    pub fn send_monitor(&self) -> Arc<DataChannel> {
        self.inner.clone()
    }
    pub async fn recv(&mut self) -> Result<Vec<u8>> {
        loop {
            let (n, is_text) = self.inner.read_data_channel(&mut self.buf).await?;
            ensure!(!is_text && n > 0, "expected binary data");
            if let Some(packet) = self.assembler.accept(&self.buf[..n], self.reliable)? {
                return Ok(packet);
            }
        }
    }
    // With a single writer and no later writes, the upstream receipt watermark
    // (total queued minus buffered) is reached exactly when the stream drains.
    async fn drain(&self) {
        self.wait_for_buffer(0).await;
    }

    async fn wait_for_buffer(&self, threshold: usize) {
        // Arm before checking. An ACK racing the check either leaves a Notify
        // permit or is reflected in buffered_amount. Recheck stale permits.
        self.inner.set_buffered_amount_low_threshold(threshold);
        while self.inner.buffered_amount() > threshold {
            self.drained.notified().await;
        }
    }

    async fn send(&self, packet: &[u8], delivery: Delivery) -> Result<()> {
        ensure!(
            self.reliable || matches!(delivery, Delivery::Queue),
            "receipt requires reliable channel"
        );
        let size = if self.reliable {
            segment_size(packet.len(), self.target, self.limit)?
        } else {
            ensure!(
                !packet.is_empty() && packet.len() <= self.limit,
                "invalid unreliable length"
            );
            packet.len()
        };
        let total = packet.len().div_ceil(size);
        let started = if let Delivery::PreSpawn {
            stage,
            trace,
            deadline,
        } = delivery
        {
            let now = tokio::time::Instant::now();
            trace.event(format_args!(
                "SCTP {stage} segments={total} window={SPAWN_WINDOW} sliding payload={size} bytes remaining_ms={}",
                deadline.saturating_duration_since(now).as_millis()
            ));
            Some(now)
        } else {
            None
        };
        ensure!(
            self.inner.buffered_amount() + packet.len() + total <= 4194304,
            "send queue full"
        );
        let elapsed_ms = || started.map_or(0, |t| t.elapsed().as_millis());
        for (i, part) in packet.chunks(size).enumerate() {
            let mut frame = Vec::with_capacity(part.len() + 1);
            frame.push((total - i - 1) as u8);
            frame.extend(part);
            self.inner.write(&Bytes::from(frame)).await?;
            let Delivery::PreSpawn {
                stage,
                trace,
                deadline,
            } = delivery
            else {
                // When two short fragments fit one SCTP packet, give the
                // sender a chance to flush before writing the next. No ACK
                // round trip is added to routine game traffic.
                if total > 1 && i + 1 < total && size <= 600 {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
                continue;
            };
            let sent = i + 1;
            // Leave at most three full frames outstanding before writing
            // another. A partial SACK can now advance the countdown even if
            // an earlier DATA chunk is lost. Only the stage boundary needs
            // a full receipt. Retransmission stays entirely within SCTP.
            let wait = async {
                if sent == total {
                    self.drain().await;
                } else {
                    let _ = tokio::time::timeout(SPAWN_SPACING, self.drain()).await;
                    self.wait_for_buffer((SPAWN_WINDOW - 1) * (size + 1)).await;
                }
            };
            if tokio::time::timeout_at(deadline, wait).await.is_err() {
                trace.event(format_args!(
                    "SCTP {stage} timeout queued={sent}/{total} pending bytes={} elapsed_ms={}",
                    self.inner.buffered_amount(),
                    elapsed_ms()
                ));
                anyhow::bail!("pre-spawn SCTP receipt timed out");
            }
        }
        match delivery {
            Delivery::Queue => {}
            Delivery::Receipt => self.drain().await,
            Delivery::PreSpawn { stage, trace, .. } => trace.event(format_args!(
                "SCTP {stage} acknowledged elapsed_ms={}",
                elapsed_ms()
            )),
        }
        Ok(())
    }
}

impl Transport for Channel {
    fn batch_budget(&self) -> usize {
        // Room for Bedrock framing, deflate expansion and the 255-segment
        // countdown, even for incompressible resource-pack contents.
        (self.target * 220).clamp(1024, 160 * 1024)
    }
    fn trace_receive_timeout(&self, trace: JoinTrace) {
        trace.event(format_args!(
            "SCTP receive timeout partial bytes={} remaining segments={} send pending bytes={}",
            self.assembler.buffer.len(),
            self.assembler.expected.map_or(0, |n| usize::from(n) + 1),
            self.inner.buffered_amount()
        ));
    }
    fn pending_bytes(&self) -> Option<usize> {
        Some(self.inner.buffered_amount())
    }
    async fn recv(&mut self) -> Result<Vec<u8>> {
        Channel::recv(self).await
    }
    async fn transmit(&mut self, data: &[u8], delivery: Delivery) -> Result<()> {
        self.send(data, delivery).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes_respect_mtu_target_countdown_and_negotiated_limit() {
        let target = 1200 - OVERHEAD;
        for len in [1, target, target + 1, 10000, 262144 + 256, 255 * target] {
            let size = segment_size(len, target, 9999).unwrap();
            assert!(size <= target && len.div_ceil(size) <= 255);
        }
        assert_eq!(
            segment_size(255 * target + 1, target, 9999).unwrap(),
            target + 1
        );
        assert_eq!(segment_size(1000, target, 500).unwrap(), 500);
        assert!(segment_size(255 * 500 + 1, target, 500).is_err());
        assert!(segment_size(0, target, 9999).is_err());
    }
    #[test]
    fn startup_batches_leave_room_for_transport_headers() {
        use crate::bedrock::world::{AFTER, BEFORE};
        for batch in [BEFORE, AFTER] {
            let size = segment_size(batch.len(), RELIABLE_PAYLOAD, 9999).unwrap();
            // Allow an extra byte for the NetherNet countdown and up to
            // 127 bytes for headers/padding on a path carrying 896 bytes.
            assert!(size + 128 <= 896);
            assert!(batch.len().div_ceil(size) <= MAX_SEGMENTS);
        }
    }
    #[test]
    fn countdown_and_reset() {
        let mut a = Assembler::default();
        assert!(a.accept(&[1, 10], false).is_err());
        assert!(a.accept(&[2, 1], true).unwrap().is_none());
        assert!(a.accept(&[0, 2], true).is_err());
        assert!(a.accept(&[1, 3], true).unwrap().is_none());
        assert_eq!(a.accept(&[0, 4], true).unwrap(), Some(vec![3, 4]));
        assert!(a.accept(&[0], false).is_err());
        assert!(a.accept(&vec![0; MAX_PAYLOAD + 2], true).is_err());
    }
}
