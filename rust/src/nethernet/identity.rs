//! NetherNet's P-384 identity pins the DTLS fingerprint. Game/Xbox authentication
//! is a distinct layer and must still verify the token and matching public key.
use anyhow::{ensure, Context, Result};
use base64::{
    engine::general_purpose::{STANDARD as B64, URL_SAFE_NO_PAD as URL},
    Engine,
};
use openssl::{
    bn::BigNum,
    ec::{EcGroup, EcKey},
    ecdsa::EcdsaSig,
    nid::Nid,
    pkey::{PKey, Private, Public},
    sha::{sha256, sha384},
};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Identity {
    key: EcKey<Private>,
    encoded: String,
    domain: String,
    pub id: u64,
}

fn now() -> Result<i64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64)
}
fn curve() -> Result<EcGroup> {
    Ok(EcGroup::from_curve_name(Nid::SECP384R1)?)
}
fn canonical(fp: &str) -> Result<String> {
    let (algorithm, digest) = fp.split_once(' ').context("missing DTLS fingerprint")?;
    ensure!(
        algorithm.eq_ignore_ascii_case("sha-256")
            && digest.len() == 95
            && digest
                .split(':')
                .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid DTLS fingerprint"
    );
    Ok(serde_json::to_string(
        &json!({"fingerprint":[{"algorithm":algorithm,"digest":digest}]}),
    )?)
}

impl Identity {
    pub fn load(path: &Path, domain: String) -> Result<Self> {
        let key = match fs::read(path) {
            Ok(pem) => PKey::private_key_from_pem_passphrase(&pem, b"")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let ec = EcKey::generate(&*curve()?)?;
                let key = PKey::from_ec_key(ec)?;
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut options = fs::OpenOptions::new();
                options.create_new(true).write(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.open(path)?;
                file.write_all(&key.private_key_to_pem_pkcs8()?)?;
                file.sync_all()?;
                key
            }
            Err(e) => return Err(e.into()),
        };
        let der = key.public_key_to_der()?;
        let key = key.ec_key()?;
        ensure!(
            key.group().curve_name() == Some(Nid::SECP384R1),
            "expected P-384 identity"
        );
        key.check_key()?;
        let id = u64::from_le_bytes(sha256(&der)[..8].try_into().unwrap()) & i64::MAX as u64 | 1;
        Ok(Self {
            key,
            encoded: B64.encode(der),
            domain,
            id,
        })
    }

    fn sign(&self, input: &str) -> Result<String> {
        let sig = EcdsaSig::sign(&sha384(input.as_bytes()), &self.key)?;
        let mut out = sig.r().to_vec_padded(48)?;
        out.extend(sig.s().to_vec_padded(48)?);
        Ok(URL.encode(out))
    }

    pub fn issue(&self, fp: &str) -> Result<String> {
        let t = now()?;
        let header = URL.encode(json!({"alg":"ES384","x5u":self.encoded}).to_string());
        let claims = URL.encode(json!({"cpk":self.encoded,"iat":t,"exp":t+60}).to_string());
        let input = format!("{header}.{claims}");
        let token = format!("{input}.{}", self.sign(&input)?);
        let alg = URL.encode(r#"{"alg":"ES384"}"#);
        let sig = self.sign(&format!("{alg}.{}", URL.encode(canonical(fp)?)))?;
        let assertion = json!({"token":token,"fingerprints":format!("{alg}..{sig}")}).to_string();
        Ok(B64.encode(
            json!({"assertion":assertion,"idp":{"domain":self.domain,"protocol":"default"}})
                .to_string(),
        ))
    }
}

fn public_key(cpk: &Value) -> Result<EcKey<Public>> {
    let key = if let Some(s) = cpk.as_str() {
        PKey::public_key_from_der(&B64.decode(s)?)?.ec_key()?
    } else {
        ensure!(cpk["kty"] == "EC" && cpk["crv"] == "P-384", "invalid JWK");
        let coordinate = |v: &Value| -> Result<BigNum> {
            let bytes = URL.decode(v.as_str().context("missing coordinate")?)?;
            ensure!(bytes.len() == 48, "invalid coordinate");
            Ok(BigNum::from_slice(&bytes)?)
        };
        let (x, y) = (coordinate(&cpk["x"])?, coordinate(&cpk["y"])?);
        EcKey::from_public_key_affine_coordinates(&*curve()?, &x, &y)?
    };
    ensure!(
        key.group().curve_name() == Some(Nid::SECP384R1),
        "expected P-384 public key"
    );
    key.check_key()?;
    Ok(key)
}

fn parts(s: &str) -> Result<(&str, &str, Vec<u8>)> {
    let mut fields = s.split('.');
    let header = fields.next().unwrap();
    let payload = fields.next().context("missing claims")?;
    let sig = URL.decode(fields.next().context("missing signature")?)?;
    ensure!(fields.next().is_none(), "invalid compact signature");
    Ok((header, payload, sig))
}

pub fn verify(encoded: &str, fp: &str) -> Result<[u8; 32]> {
    let envelope: Value = serde_json::from_slice(&B64.decode(encoded)?)?;
    let idp = &envelope["idp"];
    ensure!(
        idp["protocol"] == "default" && idp["domain"].as_str().is_some_and(|d| !d.is_empty()),
        "invalid identity provider"
    );
    let inner: Value = serde_json::from_str(
        envelope["assertion"]
            .as_str()
            .context("missing assertion")?,
    )?;
    let (header, claims, _) = parts(inner["token"].as_str().context("missing token")?)?;
    let _: serde_json::Map<String, Value> = serde_json::from_slice(&URL.decode(header)?)?;
    let claims: Value = serde_json::from_slice(&URL.decode(claims)?)?;
    let time = now()?;
    for field in ["exp", "nbf", "iat"] {
        if !claims[field].is_null() {
            let t = claims[field].as_f64().context("invalid timestamp")? as i64;
            ensure!(
                if field == "exp" {
                    time - 60 < t
                } else {
                    time + 60 >= t
                },
                "token outside validity period"
            );
        }
    }
    // Match AssertionIdentityVerifier without a custom TokenVerifier. The
    // detached signature proves possession of cpk, not trust in the JWT issuer.
    let key = public_key(&claims["cpk"])?;
    let (protected, payload, bytes) = parts(
        inner["fingerprints"]
            .as_str()
            .context("missing signature")?,
    )?;
    let alg: Value = serde_json::from_slice(&URL.decode(protected)?)?;
    ensure!(
        payload.is_empty() && alg["alg"] == "ES384" && bytes.len() == 96,
        "invalid signature encoding"
    );
    let sig = EcdsaSig::from_private_components(
        BigNum::from_slice(&bytes[..48])?,
        BigNum::from_slice(&bytes[48..])?,
    )?;
    let input = format!("{protected}.{}", URL.encode(canonical(fp)?));
    ensure!(
        sig.verify(&sha384(input.as_bytes()), &key)?,
        "identity mismatch"
    );
    Ok(sha256(&key.public_key_to_der()?))
}

#[cfg(test)]
impl Identity {
    pub fn test_login(&self) -> crate::bedrock::wire::Packet {
        self.login_as("Tester", "38124625-7f52-4360-a41a-2b986307a2a3")
    }
    pub fn login_as(&self, name: &str, id: &str) -> crate::bedrock::wire::Packet {
        let token = |claims: Value| {
            let h = URL.encode(json!({"alg":"ES384","x5u":self.encoded}).to_string());
            let input = format!("{h}.{}", URL.encode(claims.to_string()));
            format!("{input}.{}", self.sign(&input).unwrap())
        };
        let jwt = token(
            json!({"cpk":self.encoded,"aud":"api://auth-minecraft-services/multiplayer","leguuid":id,"xname":""}),
        );
        let client =
            token(json!({"ThirdPartyName":name,"SkinId":"test","SkinData":B64.encode([0;8192])}));
        Self::login_packet(2, jwt, client)
    }
    pub async fn test_online_login(
        &self,
        game: &crate::bedrock::Game,
    ) -> Result<crate::bedrock::wire::Packet> {
        let jwt = game.test_service_token(&self.encoded).await?;
        let header = URL.encode(json!({"alg":"ES384","x5u":self.encoded}).to_string());
        let claims = URL.encode(
            json!({"ThirdPartyName":"Other","PersonaSkin":true,
            "SkinId":"persona","SkinData":"","SkinImageHeight":0,"SkinImageWidth":0})
            .to_string(),
        );
        let input = format!("{header}.{claims}");
        let client = format!("{input}.{}", self.sign(&input)?);
        Ok(Self::login_packet(0, jwt, client))
    }
    fn login_packet(kind: u8, jwt: String, client: String) -> crate::bedrock::wire::Packet {
        let info = json!({"AuthenticationType":kind,"Token":jwt}).to_string();
        let mut body = Vec::new();
        for s in [info, client] {
            body.extend_from_slice(&(s.len() as u32).to_le_bytes());
            body.extend_from_slice(s.as_bytes());
        }
        let mut p = crate::bedrock::wire::Packet::new(1);
        p.raw(&crate::network::PROTOCOL.to_be_bytes());
        p.bytes(&body);
        p
    }
}
