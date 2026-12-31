//! LoginPacketHandler and Process{OpenId,SelfSigned}LoginTask for protocol 2259.
use super::wire::Reader;
use crate::network::{NETWORK_VERSION, PROTOCOL};
use anyhow::{bail, ensure, Context, Result};
use base64::{
    alphabet,
    engine::{
        general_purpose::{GeneralPurpose, GeneralPurposeConfig},
        DecodePaddingMode,
    },
    Engine,
};
use openssl::{
    bn::BigNum,
    ecdsa::EcdsaSig,
    hash::{hash, MessageDigest},
    nid::Nid,
    pkey::{PKey, Public},
    rsa::Rsa,
    sha::{sha256, sha384},
    sign::Verifier,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use uuid::Uuid;

// PHP accepts padded and unpadded Base64. Keep the original compact JWT
// segments intact for signature verification, including any padding.
const BASE64_CONFIG: GeneralPurposeConfig =
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
const URL: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    BASE64_CONFIG.with_encode_padding(false),
);
const B64: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, BASE64_CONFIG);

const AUDIENCE: &str = "api://auth-minecraft-services/multiplayer";
const FALLBACK: &str = "https://authorization.franchise.minecraft-services.net";

#[derive(Debug)]
pub struct Player {
    pub name: String,
    pub uuid: Uuid,
    pub xuid: String,
    pub skin: Vec<u8>,
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().context("missing login field")
}

struct Token<'a> {
    header: Value,
    claims: Value,
    input: &'a str,
    signature: Vec<u8>,
}
impl<'a> Token<'a> {
    fn parse(jwt: &'a str) -> Result<Self> {
        let (input, sig) = jwt.rsplit_once('.').context("missing signature")?;
        let (head, body) = input.split_once('.').context("missing payload")?;
        ensure!(
            head.len() <= 8192 && sig.len() <= 2048,
            "oversized JWT header or signature"
        );
        let header: Value = serde_json::from_slice(&URL.decode(head)?)?;
        ensure!(
            header["crit"].is_null() && header["b64"].is_null(),
            "unsupported JWT extension"
        );
        Ok(Self {
            header,
            claims: serde_json::from_slice(&URL.decode(body)?)?,
            input,
            signature: URL.decode(sig)?,
        })
    }
    fn verify_ec(&self, key: &PKey<Public>) -> Result<()> {
        ensure!(
            self.header["alg"] == "ES384" && self.signature.len() == 96,
            "expected ES384"
        );
        let sig = EcdsaSig::from_private_components(
            BigNum::from_slice(&self.signature[..48])?,
            BigNum::from_slice(&self.signature[48..])?,
        )?;
        ensure!(
            sig.verify(&sha384(self.input.as_bytes()), &*key.ec_key()?)?,
            "invalid client signature"
        );
        Ok(())
    }
    fn validate_time(&self, require_expiry: bool) -> Result<()> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        if require_expiry || !self.claims["exp"].is_null() {
            ensure!(
                self.claims["exp"].as_i64().context("invalid expiry")? >= now - 60,
                "expired token"
            )
        }
        if !self.claims["nbf"].is_null() {
            ensure!(
                self.claims["nbf"].as_i64().context("invalid timestamp")? <= now + 60,
                "premature token"
            )
        }
        Ok(())
    }
}

#[derive(Default)]
struct KeyCache {
    issuer: String,
    keys: HashMap<String, PKey<Public>>,
    refreshed: Option<Instant>,
    attempted: Option<Instant>,
}
async fn document(client: &reqwest::Client, uri: &str) -> Result<Value> {
    let url = reqwest::Url::parse(uri)?;
    ensure!(
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|h| h.ends_with(".minecraft-services.net")),
        "unexpected service"
    );
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            data.len() + chunk.len() <= 1_048_576,
            "oversized discovery document"
        );
        data.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&data)?)
}
impl KeyCache {
    async fn refresh(&mut self) -> Result<()> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let endpoint = format!("https://client.discovery.minecraft-services.net/api/v1.0/discovery/MinecraftPE/builds/{NETWORK_VERSION}");
        let discovery = document(&client, &endpoint).await.unwrap_or_default();
        let base = discovery
            .pointer("/result/serviceEnvironments/auth/prod/serviceUri")
            .and_then(Value::as_str)
            .unwrap_or(FALLBACK)
            .trim_end_matches('/');
        let config = document(&client, &format!("{base}/.well-known/openid-configuration"))
            .await
            .unwrap_or_default();
        let issuer = config["issuer"].as_str().unwrap_or(base);
        let fallback = format!("{base}/.well-known/keys");
        let jwks = document(&client, config["jwks_uri"].as_str().unwrap_or(&fallback))
            .await
            .context("Minecraft OpenID key download failed")?;
        let mut keys = HashMap::new();
        for k in jwks["keys"].as_array().context("invalid key set")? {
            if k["kty"] != "RSA"
                || (!k["alg"].is_null() && k["alg"] != "RS256")
                || (!k["use"].is_null() && k["use"] != "sig")
            {
                continue;
            }
            let n = BigNum::from_slice(&URL.decode(field(k, "n")?)?)?;
            let e = BigNum::from_slice(&URL.decode(field(k, "e")?)?)?;
            ensure!(
                (2048..=8192).contains(&n.num_bits()),
                "unexpected RSA key size"
            );
            keys.insert(
                field(k, "kid")?.to_owned(),
                PKey::from_rsa(Rsa::from_public_components(n, e)?)?,
            );
        }
        ensure!(!keys.is_empty(), "missing service keys");
        self.keys = keys;
        self.issuer = issuer.to_owned();
        self.refreshed = Some(Instant::now());
        Ok(())
    }
    async fn verify(&mut self, jwt: &Token<'_>) -> Result<()> {
        ensure!(jwt.header["alg"] == "RS256", "expected RS256");
        let kid = field(&jwt.header, "kid")?;
        ensure!(!kid.is_empty() && kid.len() <= 256, "invalid key id");
        let fresh = self
            .refreshed
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3600));
        if !fresh || !self.keys.contains_key(kid) {
            ensure!(
                self.attempted
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(30)),
                "retry later"
            );
            self.attempted = Some(Instant::now());
            self.refresh().await?;
        }
        ensure!(jwt.claims["iss"] == self.issuer, "unexpected issuer");
        let key = self.keys.get(kid).context("unknown key id")?;
        let mut verifier = Verifier::new(MessageDigest::sha256(), key)?;
        ensure!(
            verifier.verify_oneshot(&jwt.signature, jwt.input.as_bytes())?,
            "invalid service signature"
        );
        Ok(())
    }
}

#[derive(Default)]
pub struct Auth(Mutex<KeyCache>);
#[derive(Clone, Copy)]
pub(super) enum LoginTransport {
    WebRtc(Option<[u8; 32]>),
    RakNet,
}

pub(super) fn valid_username(name: &str) -> bool {
    (1..=16).contains(&name.len())
        && !matches!(name.to_ascii_lowercase().as_str(), "console" | "rcon")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_'))
}
impl Auth {
    pub async fn login(
        &self,
        mut packet: Reader<'_>,
        online: bool,
        transport: LoginTransport,
    ) -> Result<(Player, PKey<Public>)> {
        ensure!(
            packet.take(4)? == PROTOCOL.to_be_bytes(),
            "incorrect game version"
        );
        let mut request = Reader(packet.bytes()?);
        packet.end()?;
        let info = request.fixed_string()?;
        let client_data = request.fixed_string()?;
        request.end()?;
        ensure!(
            info.len() <= 256 * 1024 && client_data.len() <= 2 * 1024 * 1024,
            "oversized login"
        );
        let info: Value = serde_json::from_str(info).context("invalid auth info JSON")?;
        let token = Token::parse(field(&info, "Token").context("missing auth token")?)
            .context("malformed auth token")?;
        let full = match info["AuthenticationType"].as_u64() {
            Some(0) => true,
            Some(2) if !online => false,
            _ => bail!("unsupported authentication type"),
        };
        ensure!(token.claims["aud"] == AUDIENCE, "unexpected audience");
        let der = B64
            .decode(field(&token.claims, "cpk").context("missing client public key")?)
            .context("invalid client key encoding")?;
        ensure!(der.len() <= 512, "oversized client key");
        let key = PKey::public_key_from_der(&der)?;
        let ec = key.ec_key()?;
        ensure!(
            ec.group().curve_name() == Some(Nid::SECP384R1) && key.public_key_to_der()? == der,
            "invalid client key"
        );
        ec.check_key()?;
        if let LoginTransport::WebRtc(Some(expected)) = transport {
            ensure!(
                openssl::memcmp::eq(&expected, &sha256(&der)),
                "transport binding mismatch"
            );
        } else if matches!(transport, LoginTransport::WebRtc(None)) {
            ensure!(!full, "missing transport identity");
        }
        if full {
            self.0.lock().await.verify(&token).await?
        } else {
            token.verify_ec(&key)?
        }
        token.validate_time(full)?;
        let client = Token::parse(client_data).context("malformed client data JWT")?;
        ensure!(
            B64.decode(field(&client.header, "x5u").context("missing client x5u")?)
                .context("invalid x5u encoding")?
                == der,
            "client key mismatch"
        );
        client.verify_ec(&key)?;
        client.validate_time(false)?;
        let claims = &token.claims;
        let mut name = field(claims, "xname").context("missing Xbox name")?;
        let uuid = if full {
            let xid = field(claims, "xid").context("missing Xbox user ID")?;
            ensure!(xid.parse::<u64>()?.to_string() == xid, "invalid XUID");
            // PocketMine's stable version-3 player ID for Xbox accounts.
            let digest = hash(
                MessageDigest::md5(),
                format!("pocket-auth-1-xuid:{xid}").as_bytes(),
            )?;
            uuid::Builder::from_md5_bytes(digest.as_ref().try_into()?).into_uuid()
        } else {
            if name.is_empty() {
                name = field(&client.claims, "ThirdPartyName")?
            }
            Uuid::parse_str(field(claims, "leguuid")?)?
        };
        ensure!(valid_username(name), "invalid username");
        Ok((
            Player {
                name: name.into(),
                xuid: if full {
                    field(claims, "xid")?.into()
                } else {
                    String::new()
                },
                skin: legacy_skin(&client.claims)?,
                uuid,
            },
            key,
        ))
    }
}

// Encode the validated legacy skin once, matching LegacySkinAdapter. Ignore
// client trust flags and use the server's own full skin identifier.
fn legacy_skin(claims: &Value) -> Result<Vec<u8>> {
    // LegacySkinAdapter replaces persona models with an opaque 64x64
    // solid-colour skin. Persona metadata must not be sent as a classic model.
    if claims["PersonaSkin"] == true {
        return persona_skin();
    }
    let id = field(claims, "SkinId").context("missing skin ID")?;
    let data = B64
        .decode(field(claims, "SkinData").context("missing skin data")?)
        .context("invalid skin encoding")?;
    let patch = B64
        .decode(claims["SkinResourcePatch"].as_str().unwrap_or_default())
        .context("invalid skin patch encoding")?;
    let cape = if claims["CapeOnClassicSkin"] == true {
        Vec::new()
    } else {
        B64.decode(claims["CapeData"].as_str().unwrap_or_default())?
    };
    let geometry = B64.decode(claims["SkinGeometryData"].as_str().unwrap_or_default())?;
    encode_skin(id, &data, &patch, &cape, &geometry)
}

pub(super) fn persona_skin() -> Result<Vec<u8>> {
    let mut pixel = [255u8; 4];
    getrandom::fill(&mut pixel[..3]).map_err(|_| anyhow::anyhow!("skin colour unavailable"))?;
    encode_skin("Standard_Custom", &pixel.repeat(4096), &[], &[], &[])
}

pub(super) fn encode_skin(
    id: &str,
    data: &[u8],
    patch: &[u8],
    cape: &[u8],
    geometry: &[u8],
) -> Result<Vec<u8>> {
    ensure!((1..=32767).contains(&id.len()), "invalid skin ID");
    let mut p = super::wire::Packet::default();
    let (width, height): (u32, u32) = match data.len() {
        8192 => (64, 32),
        16384 => (64, 64),
        65536 => (128, 128),
        _ => bail!("invalid skin size"),
    };
    let mut geometry_name = "geometry.humanoid.custom".to_owned();
    if !patch.is_empty() {
        let patch: Value = serde_json::from_slice(patch).context("invalid skin patch JSON")?;
        geometry_name = field(&patch["geometry"], "default")
            .context("missing skin geometry name")?
            .to_owned();
        ensure!(geometry_name.len() <= 1024, "oversized geometry name");
    }
    p.string(id);
    p.string(&serde_json::json!({"geometry":{"default":geometry_name}}).to_string());
    p.raw(&width.to_le_bytes());
    p.raw(&height.to_le_bytes());
    p.bytes(data);
    p.uint(0); // animations
    match cape.len() {
        0 => p.raw(&[0; 8]),
        8192 => {
            p.raw(&64u32.to_le_bytes());
            p.raw(&32u32.to_le_bytes())
        }
        _ => bail!("invalid cape"),
    }
    p.bytes(cape);
    if geometry.is_empty() {
        p.string("{}")
    } else {
        ensure!(geometry.len() <= 256 * 1024, "oversized geometry");
        let _: Value = serde_json::from_slice(geometry).context("invalid skin geometry JSON")?;
        p.bytes(geometry);
    }
    p.string(NETWORK_VERSION);
    p.string("");
    p.string("");
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    p.string(
        &uuid::Builder::from_random_bytes(random)
            .into_uuid()
            .to_string(),
    );
    p.raw(&[1, 0, 0, 0, 0]); // wide arms, default colour
    p.raw(&[0, 0, 0, 0, 0, 1, 1]); // persona lists, premium, persona, cape, primary, override
    p.string("true");
    p.string("");
    Ok(p.0)
}

// Use a throwaway issuer confined to this test Game. The WebRTC test still
// exercises the production OpenID, client signature and identity checks.
#[cfg(test)]
impl super::Game {
    pub(crate) async fn test_service_token(&self, public_key: &str) -> Result<String> {
        use openssl::sign::Signer;
        use serde_json::json;
        let key = PKey::from_rsa(Rsa::generate(2048)?)?;
        let public = PKey::public_key_from_der(&key.public_key_to_der()?)?;
        let issuer = "https://issuer.invalid/";
        *self.auth.0.lock().await = KeyCache {
            issuer: issuer.into(),
            keys: HashMap::from([("test".into(), public)]),
            refreshed: Some(Instant::now()),
            attempted: Some(Instant::now()),
        };
        let expiry = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 60;
        let header = json!({"alg":"RS256","kid":"test"});
        let claims = json!({"iss":issuer, "aud":AUDIENCE, "exp":expiry, "cpk":public_key,
            "xname":"Tester", "xid":"123456789"});
        let input = format!(
            "{}.{}",
            URL.encode(header.to_string()),
            URL.encode(claims.to_string())
        );
        let signature =
            Signer::new(MessageDigest::sha256(), &key)?.sign_oneshot_to_vec(input.as_bytes())?;
        Ok(format!("{input}.{}", URL.encode(signature)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::sign::Signer;
    use serde_json::json;
    #[test]
    fn persona_uses_an_opaque_legacy_skin() -> Result<()> {
        let mut claims = json!({"PersonaSkin":true, "SkinId":"persona", "SkinData":""});
        let data = legacy_skin(&claims)?;
        let mut r = Reader(&data);
        assert_eq!(r.string()?, "Standard_Custom");
        r.string()?;
        assert_eq!(r.take(8)?, [64, 0, 0, 0, 64, 0, 0, 0]);
        let pixels = r.bytes()?;
        assert_eq!(pixels.len(), 16384);
        assert_eq!(pixels[3], 255);
        assert!(pixels.as_chunks::<4>().0.iter().all(|p| p == &pixels[..4]));
        claims["PersonaSkin"] = json!(false);
        assert!(legacy_skin(&claims).is_err());
        Ok(())
    }

    #[test]
    fn signed_segments_preserve_optional_padding() -> Result<()> {
        use base64::engine::general_purpose::URL_SAFE;
        let body = URL_SAFE.encode(b"{}");
        assert!(body.ends_with('='));
        let raw = format!("{body}.{body}.AQ==");
        let parsed = Token::parse(&raw)?;
        assert_eq!(parsed.input, format!("{body}.{body}"));
        assert_eq!(parsed.signature, [1]);
        assert!(Token::parse(&format!("{body}.{body}.AQ===")).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn pinned_service_keys() -> Result<()> {
        let key = PKey::from_rsa(Rsa::generate(2048)?)?;
        let public = PKey::public_key_from_der(&key.public_key_to_der()?)?;
        let mut cache = KeyCache {
            issuer: "issuer".into(),
            keys: HashMap::from([("key".into(), public)]),
            refreshed: Some(Instant::now()),
            attempted: Some(Instant::now()),
        };
        let input = format!(
            "{}.{}",
            URL.encode(json!({"alg":"RS256","kid":"key"}).to_string()),
            URL.encode(json!({"iss":"issuer","exp":10}).to_string())
        );
        let sig =
            Signer::new(MessageDigest::sha256(), &key)?.sign_oneshot_to_vec(input.as_bytes())?;
        let raw = format!("{input}.{}", URL.encode(sig));
        let mut jwt = Token::parse(&raw)?;
        cache.verify(&jwt).await?;
        assert!(jwt.validate_time(true).is_err());
        jwt.signature[1] ^= 1;
        assert!(cache.verify(&jwt).await.is_err());
        jwt.signature[1] ^= 1;
        cache.issuer = "wrong".into();
        assert!(cache.verify(&jwt).await.is_err());
        Ok(())
    }
}
