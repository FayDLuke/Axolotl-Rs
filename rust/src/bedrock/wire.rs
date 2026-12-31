//! Bedrock batches after RequestNetworkSettings. Transport headers live outside this codec.
use anyhow::{bail, ensure, Context, Result};
use flate2::{write::DeflateEncoder, Compression, Decompress, FlushDecompress, Status};
use std::io::Write;

const MAX_BATCH: usize = 8 * 1024 * 1024;
const MAX_PACKETS: usize = 1000;

pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (slice, rest) = self.0.split_at_checked(n).context("short packet")?;
        self.0 = rest;
        Ok(slice)
    }
    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn flag(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => bail!("invalid boolean"),
        }
    }
    pub fn ulong(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for i in 0..10 {
            let b = self.byte()?;
            ensure!(i != 9 || b < 2, "varlong overflow");
            value |= u64::from(b & 127) << (7 * i);
            if b < 128 {
                ensure!(i == 0 || b != 0, "noncanonical varlong");
                return Ok(value);
            }
        }
        bail!("invalid varlong")
    }
    pub fn uint(&mut self) -> Result<u32> {
        let mut n = 0;
        for i in 0..5 {
            let b = self.byte()?;
            ensure!(i != 4 || b < 16, "varint overflow");
            n |= u32::from(b & 127) << (7 * i);
            if b < 128 {
                ensure!(i == 0 || b != 0, "noncanonical varint");
                return Ok(n);
            }
        }
        bail!("invalid varint")
    }
    pub fn int(&mut self) -> Result<i32> {
        let v = self.uint()?;
        Ok(((v >> 1) as i32) ^ -((v & 1) as i32))
    }
    pub fn float(&mut self) -> Result<f32> {
        let f = f32::from_le_bytes(self.take(4)?.try_into()?);
        ensure!(f.is_finite(), "non-finite position");
        Ok(f)
    }
    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.uint()?;
        self.take(len as usize)
    }
    pub fn string(&mut self) -> Result<&'a str> {
        Ok(std::str::from_utf8(self.bytes()?)?)
    }
    pub fn fixed_string(&mut self) -> Result<&'a str> {
        let len = u32::from_le_bytes(self.take(4)?.try_into()?);
        Ok(std::str::from_utf8(self.take(len as usize)?)?)
    }
    pub fn end(&self) -> Result<()> {
        ensure!(self.0.is_empty(), "trailing bytes");
        Ok(())
    }
}
#[derive(Clone, Default)]
pub struct Packet(pub Vec<u8>);
impl Packet {
    pub fn new(id: u32) -> Self {
        let mut p = Self::default();
        p.uint(id);
        p
    }
    pub fn raw(&mut self, data: &[u8]) {
        self.0.extend_from_slice(data)
    }
    pub fn uint(&mut self, n: u32) {
        self.ulong(n.into())
    }
    pub fn ulong(&mut self, mut n: u64) {
        while n >= 128 {
            self.0.push(n as u8 | 128);
            n >>= 7;
        }
        self.0.push(n as u8)
    }
    pub fn int(&mut self, n: i32) {
        self.uint(((n << 1) ^ (n >> 31)) as u32)
    }
    pub fn float(&mut self, f: f32) {
        self.raw(&f.to_le_bytes())
    }
    pub fn bytes(&mut self, data: &[u8]) {
        self.uint(data.len() as u32);
        self.raw(data)
    }
    pub fn string(&mut self, text: &str) {
        self.bytes(text.as_bytes())
    }
}
pub fn encode(packets: &[Packet]) -> Result<Vec<u8>> {
    ensure!(
        (1..=MAX_PACKETS).contains(&packets.len()),
        "invalid packet count"
    );
    let mut batch = Packet::default();
    for packet in packets {
        batch.bytes(&packet.0);
        ensure!(batch.0.len() <= MAX_BATCH, "batch too large");
    }
    if batch.0.len() < 256 {
        batch.0.insert(0, 255);
        return Ok(batch.0);
    }
    let mut zip = DeflateEncoder::new(vec![0], Compression::default());
    zip.write_all(&batch.0)?;
    Ok(zip.finish()?)
}

pub fn decode(frame: &[u8]) -> Result<Vec<u8>> {
    let (&method, bytes) = frame.split_first().context("missing compression")?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_BATCH,
        "invalid batch size"
    );
    match method {
        255 => Ok(bytes.to_vec()),
        0 => {
            let mut zip = Decompress::new(false);
            let mut result = Vec::new();
            let mut buffer = [0; 16384];
            loop {
                let (start, before) = (zip.total_in() as usize, zip.total_out());
                let status = zip.decompress(&bytes[start..], &mut buffer, FlushDecompress::None)?;
                let written = (zip.total_out() - before) as usize;
                ensure!(
                    result.len() + written <= MAX_BATCH,
                    "inflated batch too large"
                );
                result.extend_from_slice(&buffer[..written]);
                if status == Status::StreamEnd {
                    ensure!(
                        zip.total_in() as usize == bytes.len(),
                        "trailing compressed bytes"
                    );
                    return Ok(result);
                }
                ensure!(
                    zip.total_in() as usize > start || written != 0,
                    "truncated deflate"
                );
            }
        }
        _ => bail!("unknown compression"),
    }
}
pub fn split(data: &[u8]) -> Result<Vec<(u32, Reader<'_>)>> {
    let mut batch = Reader(data);
    let mut packets = Vec::new();
    while !batch.0.is_empty() {
        ensure!(packets.len() < MAX_PACKETS, "too many packets");
        let mut packet = Reader(batch.bytes()?);
        let id = packet.uint()?;
        ensure!(
            (1..=1023).contains(&id),
            "invalid packet header or subclient"
        );
        packets.push((id, packet));
    }
    ensure!(!packets.is_empty(), "empty batch");
    Ok(packets)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundaries() {
        for n in [0, 127, 128, 16384, u32::MAX] {
            let mut buf = Packet::default();
            buf.uint(n);
            assert_eq!(Reader(&buf.0).uint().unwrap(), n);
        }
        for raw in [&[128, 0][..], &[255, 255, 255, 255, 16], &[128]] {
            assert!(Reader(raw).uint().is_err())
        }
        for batch in [&[][..], &[0], &[3, 1], &[2, 128, 8], &[1, 2].repeat(1001)] {
            assert!(split(batch).is_err())
        }
    }
    #[test]
    fn strict_deflate() {
        let packet = Packet(vec![1; 40000]);
        let mut compressed = encode(&[packet]).unwrap();
        assert_eq!(compressed[0], 0);
        let data = decode(&compressed).unwrap();
        assert_eq!(split(&data).unwrap()[0].1 .0.len(), 39999);
        assert!(decode(&compressed[..compressed.len() - 1]).is_err());
        compressed.push(0);
        assert!(decode(&compressed).is_err());
        let mut zip = DeflateEncoder::new(vec![0], Compression::fast());
        zip.write_all(&vec![1; MAX_BATCH + 1]).unwrap();
        assert!(decode(&zip.finish().unwrap()).is_err());
    }
}
