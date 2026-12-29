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
// Limit the startup burst without imposing per-window round trips on normal
// gameplay or on the already receipt-gated resource pack transfer.
// Leave 128 bytes under a 1 KiB budget for the countdown and transport
// headers. A pair of writes lets delayed-ACK peers respond to the second
// message without having to wait for their acknowledgement timer.
// Keep the same target after spawn. A successful spawn does not imply the
// path can handle larger reliable messages during a registry or world update.
const RELIABLE_PAYLOAD: usize = 896;
const SPAWN_WINDOW: usize = 2;
const SPAWN_SPACING: std::time::Duration = std::time::Duration::from_millis(12);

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
        while self.inner.buffered_amount() != 0 {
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
        if let Delivery::PreSpawn { stage, trace, .. } = delivery {
            trace.event(format_args!(
                "SCTP {stage} segments={total} window={SPAWN_WINDOW}"
            ));
        }
        ensure!(
            self.inner.buffered_amount() + packet.len() + total <= 4194304,
            "send queue full"
        );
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
            if sent != total && !sent.is_multiple_of(SPAWN_WINDOW) {
                // Avoid back-to-back DATA datagrams on a slow path. A receipt
                // can release us early when the peer is local or the RTT is low.
                let _ = tokio::time::timeout(SPAWN_SPACING, self.drain()).await;
                continue;
            }
            // Preserve the original NetherNet countdown across windows.
            // Each new pair still requires a receipt for the previous pair.
            if tokio::time::timeout_at(deadline, self.drain())
                .await
                .is_err()
            {
                trace.event(format_args!(
                    "SCTP {stage} timeout queued={sent}/{total} pending bytes={}",
                    self.inner.buffered_amount()
                ));
                anyhow::bail!("pre-spawn SCTP receipt timed out");
            }
        }
        match delivery {
            Delivery::Queue => {}
            Delivery::Receipt => self.drain().await,
            Delivery::PreSpawn { stage, trace, .. } => {
                trace.event(format_args!("SCTP {stage} acknowledged"))
            }
        }
        Ok(())
    }
}

impl Transport for Channel {
    fn batch_budget(&self) -> usize {
        // Room for Bedrock framing, deflate expansion and the 255-segment
        // countdown, even for incompressible resource-pack contents.
        (self.target * 220).clamp(1024, 192 * 1024)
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
