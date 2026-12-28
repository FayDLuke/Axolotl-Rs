use super::*;
use crate::bedrock::wire::{self, Packet};
use bytes::Bytes;
use std::{env, fs};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use webrtc::{
    data_channel::data_channel_init::RTCDataChannelInit,
    peer_connection::sdp::session_description::RTCSessionDescription as Sdp,
};

struct TempKey(std::path::PathBuf);
impl TempKey {
    fn new() -> Self {
        Self(env::temp_dir().join(format!("axolotl-{}.key", getrandom::u64().unwrap())))
    }
}
impl Drop for TempKey {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn identity_persists_and_covers_the_fingerprint() {
    let path = TempKey::new();
    let a = Identity::load(&path.0, "test".into()).unwrap();
    let b = Identity::load(&path.0, "test".into()).unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(a.id & 1, 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path.0).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let fp = format!("sha-256 {}01", "AB:".repeat(31));
    let assertion = a.issue(&fp).unwrap();
    assert!(identity::verify(&assertion, &fp).is_ok());
    assert!(identity::verify(&assertion, &fp.replace("01", "02")).is_err());
    fs::write(&path.0, "bad key").unwrap();
    assert!(Identity::load(&path.0, "test".into()).is_err());
    assert_eq!(fs::read_to_string(&path.0).unwrap(), "bad key");
}

async fn post(addr: SocketAddr, body: &str) -> Result<(u16, String)> {
    let mut conn = TcpStream::connect(addr).await?;
    let header=format!("POST /v1/join/18446744073709551615 HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n",body.len());
    conn.write_all(header.as_bytes()).await?;
    conn.write_all(body.as_bytes()).await?;
    let mut bytes = String::new();
    conn.read_to_string(&mut bytes).await?;
    let (head, body) = bytes
        .split_once("\r\n\r\n")
        .context("invalid HTTP response")?;
    Ok((
        head.split_whitespace().nth(1).unwrap().parse()?,
        body.to_owned(),
    ))
}

async fn batch(rx: &mut mpsc::Receiver<Bytes>) -> Result<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut expected = None;
    loop {
        let frame = rx.recv().await.context("missing data segment")?;
        if let Some(n) = expected {
            assert_eq!(n, frame[0])
        }
        buffer.extend_from_slice(&frame[1..]);
        if frame[0] == 0 {
            return wire::decode(&buffer);
        }
        expected = Some(frame[0] - 1);
    }
}
async fn exchange(lan: bool) -> Result<()> {
    let key = TempKey::new();
    let mut s = Settings::parse("server-ip=127.0.0.1\nenable-ipv6=false").unwrap();
    s.online = !lan;
    let o = Options {
        key_file: Some(key.0.clone()),
        ..Default::default()
    };
    let hub = Hub::new(&s, &QueryInfo::new(&s), &o).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(http::listen(
        listener,
        hub.clone(),
        http::Config::new(&o.builtin_signaling)?,
    ));
    let mut se = SettingEngine::default();
    se.set_include_loopback_candidate(true);
    se.set_ip_filter(Box::new(|addr| addr.is_loopback()));
    let api = APIBuilder::new().with_setting_engine(se).build();
    let client = api.new_peer_connection(Default::default()).await?;
    let reliable = client.create_data_channel(channel::RELIABLE, None).await?;
    let _unreliable = client
        .create_data_channel(
            channel::UNRELIABLE,
            Some(RTCDataChannelInit {
                ordered: Some(false),
                max_retransmits: Some(0),
                ..Default::default()
            }),
        )
        .await?;
    let (tx, mut rx) = mpsc::channel(128);
    reliable.on_message(Box::new(move |msg| {
        let _ = tx.try_send(msg.data);
        Box::pin(async {})
    }));
    let offer = client.create_offer(None).await?;
    let mut gathered = client.gathering_complete_promise().await;
    client.set_local_description(offer).await?;
    gathered.recv().await;
    let mut raw = client.local_description().await.unwrap().sdp;
    if !raw.contains("a=max-message-size:") {
        raw.push_str("a=max-message-size:262144\r\n")
    }
    assert!(raw.contains("a=candidate:"));
    if s.online {
        assert_eq!(post(address, &raw).await?, (500, "37".into()));
    }
    let own = TempKey::new();
    let signer = Identity::load(&own.0, "client".into())?;
    let offer = sdp::answer(&raw, &signer, lan, &[]).unwrap();
    let answer = if lan {
        lan::test_exchange(hub.clone(), offer).await?
    } else {
        let (code, answer) = post(address, &offer.sdp).await?;
        assert_eq!(code, 200, "{answer}");
        sdp::Answer {
            sdp: answer,
            trickle: vec![],
        }
    };
    let parsed = sdp::Offer::parse(&answer.sdp, true).expect("verify server signature");
    assert!(parsed.key.is_some());
    client
        .set_remote_description(Sdp::answer(parsed.sdp)?)
        .await?;
    for candidate in answer.trickle {
        client
            .add_ice_candidate(webrtc::ice_transport::ice_candidate::RTCIceCandidateInit {
                candidate,
                ..Default::default()
            })
            .await?;
    }
    let (opened, ready) = tokio::sync::oneshot::channel();
    reliable.on_open(Box::new(move || {
        Box::pin(async move {
            let _ = opened.send(());
        })
    }));
    timeout(Duration::from_secs(6), ready)
        .await
        .context("open data channels")??;
    // The first Bedrock batch spans two countdown segments.
    reliable.send(&Bytes::from_static(&[1, 6, 0xc1, 1])).await?;
    reliable
        .send(&Bytes::from_static(&[0, 0, 0, 8, 211]))
        .await?;
    let response = timeout(Duration::from_secs(4), rx.recv())
        .await
        .context("NetworkSettings response")?
        .unwrap();
    assert_eq!(
        &response[..],
        &[0, 13, 0x8f, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
    );
    let frame = |p: Packet| -> Result<Bytes> {
        let mut frame = vec![0];
        frame.extend(wire::encode(&[p])?);
        Ok(Bytes::from(frame))
    };
    reliable.send(&frame(signer.test_login())?).await?;
    let reply = rx.recv().await.context("login response")?;
    let data = wire::decode(&reply[1..])?;
    if lan {
        assert_eq!(&data[..6], &[5, 2, 0, 0, 0, 0]);
        assert_eq!(wire::split(&data)?[1].0, 6);
        let mut have = Packet::new(8);
        have.uint(2);
        have.string("downloadingfinished");
        reliable.send(&frame(have)?).await?;
        let reply = rx.recv().await.context("pack stack")?;
        assert_eq!(wire::split(&wire::decode(&reply[1..])?)?[0].0, 7);
        let mut done = Packet::new(8);
        done.uint(3);
        done.string("resourcepackstackfinished");
        reliable.send(&frame(done)?).await?;
        let before = batch(&mut rx).await?;
        assert_eq!(wire::split(&before)?[0].0, 0x139);
        let start = batch(&mut rx).await?;
        let (id, mut game) = wire::split(&start)?.pop().unwrap();
        assert_eq!(id, 0x0b);
        assert_eq!(game.int()?, 1);
        let actor = game.uint()?;
        assert_eq!(actor, 1);
        assert_eq!(game.int()?, 0);
        assert_eq!(
            [game.float()?, game.float()?, game.float()?],
            [0.5, 5.62, 0.5]
        );
        let after = batch(&mut rx).await?;
        assert_eq!(wire::split(&after)?[0].0, 0xa2);
        let state = batch(&mut rx).await?;
        let ids: Vec<_> = wire::split(&state)?.iter().map(|p| p.0).collect();
        assert_eq!(ids, [0x1d, 0xbb, 0xbc]);
        let mut radius = Packet::new(0x45);
        radius.int(2);
        radius.raw(&[16]);
        reliable.send(&frame(radius)?).await?;
        let response = batch(&mut rx).await?;
        let packets = wire::split(&response)?;
        assert_eq!(packets[0].0, 0x46);
        assert_eq!(packets[1].0, 0x79);
        let mut chunks = 0;
        let mut spawned = false;
        while chunks < 13 {
            let data = batch(&mut rx).await?;
            for (id, mut body) in wire::split(&data)? {
                match id {
                    0x3a => {
                        let (x, z) = (body.int()?, body.int()?);
                        if chunks == 0 {
                            assert_eq!((x, z), (0, 0))
                        }
                        assert_eq!(body.int()?, 0);
                        assert_eq!(body.uint()?, 5);
                        assert_eq!(body.take(3)?, [0, 0, 0]);
                        assert!(body.bytes()?.len() > 1024);
                        assert_eq!(body.byte()?, 0);
                        body.end()?;
                        chunks += 1
                    }
                    2 => {
                        assert!(chunks >= 12);
                        assert_eq!(body.0, [0, 0, 0, 3]);
                        spawned = true
                    }
                    _ => panic!("unexpected packet {id}"),
                }
            }
        }
        assert!(spawned);
        assert!(hub.game.names().is_empty());
        let mut ack = Packet::new(0x71);
        ack.uint(actor);
        reliable.send(&frame(ack)?).await?;
        let mut ping = Packet::new(0x73);
        ping.raw(&[1; 9]);
        reliable.send(&frame(ping)?).await?;
        let pong = batch(&mut rx).await?;
        assert_eq!(wire::split(&pong)?[0].1 .0, [1, 1, 1, 1, 1, 1, 1, 1, 0]);
        assert_eq!(hub.game.names(), ["Tester"]);
        let mut chat = Packet::new(9);
        chat.raw(&[0, 1, 1]);
        chat.string("Fake");
        chat.string("Hello");
        chat.raw(&[0, 0, 0]);
        reliable.send(&frame(chat)?).await?;
        let reply = batch(&mut rx).await?;
        let (id, mut text) = wire::split(&reply)?.pop().unwrap();
        assert_eq!(id, 9);
        assert_eq!(text.take(3)?, [0, 0, 0]);
        assert_eq!(text.string()?, "<Tester> Hello");
        let mut cmd = Packet::new(0x4d);
        cmd.string("/list");
        cmd.string("player");
        cmd.raw(&[0; 16]);
        cmd.string("");
        cmd.raw(&[0; 9]);
        cmd.string("");
        reliable.send(&frame(cmd)?).await?;
        let reply = batch(&mut rx).await?;
        let (_, mut text) = wire::split(&reply)?.pop().unwrap();
        text.take(3)?;
        assert_eq!(text.string()?, "There are 1/20 players online: Tester");
    } else {
        assert_eq!(wire::split(&data)?[0].0, 5);
    }
    client.close().await?;
    hub.stop.send_replace(true);
    Ok(())
}

#[tokio::test]
#[ignore = "requires loopback TCP and UDP"]
async fn http_signed_webrtc_exchange() {
    timeout(Duration::from_secs(18), exchange(false))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
#[ignore = "requires loopback TCP and UDP"]
async fn lan_signed_webrtc_exchange() {
    timeout(Duration::from_secs(18), exchange(true))
        .await
        .unwrap()
        .unwrap();
}

fn php(mode: &str, bytes: &[u8]) -> Vec<u8> {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut child = Command::new("php")
        .args(["tests/nethernet-reference.php", mode])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "PHP reference failed: {}",
        String::from_utf8_lossy(&result.stdout)
    );
    result.stdout
}

#[test]
#[ignore = "requires PHP with OpenSSL, ctype and NETHERNET_PHP_SRC"]
fn php_net_compatibility() {
    let s = Settings::parse("").unwrap();
    let info = Info::new(&s, &QueryInfo::new(&s), 42);
    assert_eq!(
        php("status", b"000000000000002a"),
        serde_json::to_vec(&info).unwrap()
    );
    let wire = php("seal", b"test LAN payload");
    assert_eq!(lan::open(&wire).unwrap(), b"test LAN payload");
    let key = TempKey::new();
    let server = Identity::load(&key.0, "test".into()).unwrap();
    let fp = format!("sha-256 {}01", "AB:".repeat(31));
    let raw=format!("v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 0.0.0.0\r\na=ice-ufrag:abcd\r\na=ice-pwd:0123456789abcdef\r\na=fingerprint:{fp}\r\na=setup:active\r\na=mid:0\r\na=sctp-port:5000\r\na=max-message-size:262144\r\n");
    let offer = String::from_utf8(php("sign", raw.as_bytes())).unwrap();
    assert!(sdp::Offer::parse(&offer, true).unwrap().key.is_some());
    let reply = sdp::answer(&raw, &server, true, &[]).unwrap();
    assert_eq!(php("verify", reply.sdp.as_bytes()), b"ok");
}

#[tokio::test]
async fn login_binding_and_cleanup() -> Result<()> {
    use crate::bedrock::{Game, Session};
    let path = TempKey::new();
    let signer = Identity::load(&path.0, "test".into())?;
    let fp = format!("sha-256 {}", ["aa"; 32].join(":"));
    let key = identity::verify(&signer.issue(&fp)?, &fp)?;
    let settings = Settings::parse("xbox-auth=off").unwrap();
    let game = Game::new(&settings)?;
    let ip = "127.0.0.1".parse()?;
    let frame = wire::encode(&[signer.test_login()])?;
    assert!(Session::new(&game, ip, Some([0; 32]))
        .receive(&frame)
        .await
        .is_err());
    let mut bad = signer.test_login();
    let i = bad.0.len() - 4;
    bad.0[i] = if bad.0[i] == b'a' { b'b' } else { b'a' };
    assert!(Session::new(&game, ip, Some(key))
        .receive(&wire::encode(&[bad])?)
        .await
        .is_err());
    let mut first = Session::new(&game, ip, Some(key));
    assert_eq!(first.receive(&frame).await?.len(), 2);
    assert!(Session::new(&game, ip, Some(key))
        .receive(&frame)
        .await
        .is_err());
    drop(first);
    let mut next = Session::new(&game, ip, Some(key));
    next.receive(&frame).await?;
    let mut skipped = Packet::new(8);
    skipped.uint(3);
    skipped.string("resourcepackstackfinished");
    assert!(next.receive(&wire::encode(&[skipped])?).await.is_err());
    Ok(())
}
