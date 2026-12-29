//! Bedrock packet encryption for RakNet. Wire format follows EncryptionContext
//! and PrepareEncryptionTask from the pinned Axolotl-PM source.
use super::wire::Packet;
use anyhow::{ensure, Result};
use base64::{
    engine::general_purpose::{STANDARD as B64, URL_SAFE_NO_PAD as URL},
    Engine,
};
use openssl::{
    derive::Deriver,
    ec::{EcGroup, EcKey},
    ecdsa::EcdsaSig,
    nid::Nid,
    pkey::{PKey, Private, Public},
    rand::rand_bytes,
    sha::{sha384, Sha256},
    symm::{Cipher, Crypter, Mode},
};
use serde_json::json;

struct Direction {
    stream: Crypter,
    counter: u64,
}
impl Direction {
    fn new(key: &[u8; 32], mode: Mode) -> Result<Self> {
        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(&key[..12]);
        iv[15] = 2;
        let mut stream = Crypter::new(Cipher::aes_256_ctr(), mode, key, Some(&iv))?;
        stream.pad(false);
        Ok(Self { stream, counter: 0 })
    }
    fn transform(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let mut output = vec![0; input.len() + 16];
        let n = self.stream.update(input, &mut output)?;
        ensure!(n == input.len(), "incomplete packet encryption");
        output.truncate(n);
        Ok(output)
    }
    fn checksum(&mut self, key: &[u8; 32], input: &[u8]) -> [u8; 8] {
        let mut hash = Sha256::new();
        hash.update(&self.counter.to_le_bytes());
        self.counter += 1;
        hash.update(input);
        hash.update(key);
        hash.finish()[..8].try_into().unwrap()
    }
}

pub struct Encryption {
    key: [u8; 32],
    tx: Direction,
    rx: Direction,
}
impl Encryption {
    pub fn handshake(client: &PKey<Public>) -> Result<(Packet, Self)> {
        let group = EcGroup::from_curve_name(Nid::SECP384R1)?;
        let local = EcKey::generate(&group)?;
        let private = PKey::from_ec_key(local.clone())?;
        let mut salt = [0; 16];
        rand_bytes(&mut salt)?;
        let header = json!({"alg":"ES384","x5u":B64.encode(private.public_key_to_der()?)});
        let claims = json!({"salt":B64.encode(salt)});
        let input = format!(
            "{}.{}",
            URL.encode(header.to_string()),
            URL.encode(claims.to_string())
        );
        let sig = EcdsaSig::sign(&sha384(input.as_bytes()), &local)?;
        let mut raw = sig.r().to_vec_padded(48)?;
        raw.extend(sig.s().to_vec_padded(48)?);
        let mut packet = Packet::new(3);
        packet.string(&format!("{input}.{}", URL.encode(raw)));
        Ok((packet, Self::derive(&private, client, &salt)?))
    }
    pub fn derive(private: &PKey<Private>, peer: &PKey<Public>, salt: &[u8]) -> Result<Self> {
        let mut derive = Deriver::new(private)?;
        derive.set_peer(peer)?;
        let secret = derive.derive_to_vec()?;
        ensure!(
            secret.len() == 48 && salt.len() == 16,
            "invalid handshake parameters"
        );
        let mut hash = Sha256::new();
        hash.update(salt);
        hash.update(&secret);
        let key = hash.finish();
        Ok(Self {
            tx: Direction::new(&key, Mode::Encrypt)?,
            rx: Direction::new(&key, Mode::Decrypt)?,
            key,
        })
    }
    pub fn encrypt(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let mut message = Vec::with_capacity(packet.len() + 8);
        message.extend(packet);
        message.extend(self.tx.checksum(&self.key, packet));
        self.tx.transform(&message)
    }
    pub fn decrypt(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        ensure!(message.len() >= 9, "short encrypted packet");
        let mut plain = self.rx.transform(message)?;
        let n = plain.len() - 8;
        let checksum = self.rx.checksum(&self.key, &plain[..n]);
        ensure!(
            openssl::memcmp::eq(&checksum, &plain[n..]),
            "invalid packet checksum"
        );
        plain.truncate(n);
        Ok(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn php_openssl_stream_and_packet_counters() -> Result<()> {
        // Two consecutive batches from PHP openssl_encrypt with the upstream
        // counter, payload and key checksum, using an entirely synthetic key.
        let key = [7; 32];
        let mut stream = Encryption {
            key,
            tx: Direction::new(&key, Mode::Encrypt)?,
            rx: Direction::new(&key, Mode::Decrypt)?,
        };
        let a = stream.encrypt(b"first")?;
        let b = stream.encrypt(b"second packet")?;
        let expected = B64.decode("qPI4THLdr9od0cYr2qrDFyPL4zCJHwcKC/WTg0FwwkLIDQ==")?;
        assert_eq!([&a[..], &b[..]].concat(), expected);
        assert_eq!(stream.decrypt(&a)?, b"first");
        assert_eq!(stream.decrypt(&b)?, b"second packet");
        assert!(stream.decrypt(&[0; 8]).is_err());
        assert!(stream.decrypt(&[0; 16]).is_err());
        Ok(())
    }
}
