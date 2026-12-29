use anyhow::{ensure, Result};
use bytes::Bytes;
use std::sync::Arc;
use tokio::sync::Notify;
use webrtc::data::data_channel::DataChannel;

pub const RELIABLE: &str = "ReliableDataChannel";
pub const UNRELIABLE: &str = "UnreliableDataChannel";
const MAX_PAYLOAD: usize = 256 * 9999;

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
    assembler: Assembler,
    buf: Vec<u8>,
}
impl Channel {
    pub fn new(inner: Arc<DataChannel>, reliable: bool, limit: usize) -> Self {
        let drained = Arc::new(Notify::new());
        let notify = drained.clone();
        inner.set_buffered_amount_low_threshold(0);
        inner.on_buffered_amount_low(Box::new(move || {
            notify.notify_one();
            Box::pin(async {})
        }));
        Self {
            inner,
            drained,
            reliable,
            // Non-detached webrtc-rs peers have a 65535 byte receive buffer
            // even when the negotiated SCTP maximum is larger. Count the header.
            limit: limit.min(u16::MAX as usize - 1),
            assembler: Assembler::default(),
            buf: vec![0; 262144],
        }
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
    pub async fn send_with_receipt(&mut self, packet: &[u8]) -> Result<()> {
        ensure!(self.reliable, "receipt requires reliable channel");
        self.send(packet).await?;
        while self.inner.buffered_amount() != 0 {
            self.drained.notified().await;
        }
        Ok(())
    }
    pub async fn send(&self, packet: &[u8]) -> Result<()> {
        let total = packet.len().div_ceil(self.limit);
        ensure!(
            total <= 255 && (self.reliable || total <= 1),
            "too many fragments"
        );
        ensure!(
            self.inner.buffered_amount() + packet.len() + total <= 4194304,
            "send queue full"
        );
        for (i, part) in packet.chunks(self.limit).enumerate() {
            let mut frame = Vec::with_capacity(part.len() + 1);
            frame.push((total - i - 1) as u8);
            frame.extend(part);
            self.inner.write(&Bytes::from(frame)).await?;
        }
        Ok(())
    }
}

impl crate::bedrock::connection::Transport for Channel {
    async fn recv(&mut self) -> Result<Vec<u8>> {
        Channel::recv(self).await
    }
    async fn transmit(&mut self, data: &[u8], confirm: bool) -> Result<()> {
        if confirm {
            self.send_with_receipt(data).await
        } else {
            self.send(data).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
