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
// Model a UDP path that starts dropping large outbound datagrams during
// pre-spawn. Both ICE peers must go through the relay, including retransmits.
struct TestPath {
    port: u16,
    limited: Arc<std::sync::atomic::AtomicBool>,
    recovery: tokio::sync::oneshot::Receiver<(usize, usize)>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for TestPath {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl TestPath {
    async fn new(server: SocketAddr, offer: &mut String) -> Result<Self> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let port = socket.local_addr()?.port();
        let client_port = offer
            .lines()
            .find(|s| s.starts_with("a=candidate:") && s.contains(" 127.0.0.1 "))
            .and_then(|s| s.split_whitespace().nth(5))
            .context("missing loopback candidate")?
            .parse()?;
        let client = SocketAddr::new(server.ip(), client_port);
        *offer = offer.replace(
            &format!("127.0.0.1 {client_port} typ"),
            &format!("127.0.0.1 {port} typ"),
        );
        let limited = Arc::new(AtomicBool::new(false));
        let (report, recovery) = tokio::sync::oneshot::channel();
        let active = limited.clone();
        let task = tokio::spawn(async move {
            let mut report = Some(report);
            let mut count = 0;
            let mut lost = 0;
            let mut buf = vec![0; 65536];
            while let Ok((n, from)) = socket.recv_from(&mut buf).await {
                let dest = if from == server {
                    if active.load(Ordering::Relaxed) {
                        if n > 896 {
                            eprintln!("dropped oversized datagram {n}");
                            continue;
                        }
                        // Lose the last shapes DATA datagram.
                        // The sender must recover without restarting the
                        // NetherNet countdown or sending a second copy of the batch.
                        if n > 700 {
                            count += 1;
                            if count == 12 {
                                lost = n;
                                continue;
                            }
                            if count == 13 {
                                let _ = report.take().unwrap().send((lost, n));
                            }
                        }
                    }
                    client
                } else if from == client {
                    server
                } else {
                    continue;
                };
                socket.send_to(&buf[..n], dest).await.unwrap();
            }
        });
        Ok(Self {
            port,
            limited,
            recovery,
            task,
        })
    }
}

async fn exchange(lan: bool, protocol: u32, online_login: bool) -> Result<()> {
    let key = TempKey::new();
    let mut s = Settings::parse(if online_login {
        "server-ip=127.0.0.1\nenable-ipv6=false\ngamemode=creative\nview-distance=6\nmax-players=5"
    } else {
        "server-ip=127.0.0.1\nenable-ipv6=false"
    })
    .unwrap();
    s.online = !lan;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let o = Options {
        ice_udp_mux: online_login,
        port_range: online_login.then(|| vec![address.port(); 2]),
        advertise_addresses: online_login.then(|| vec![address.ip()]),
        key_file: Some(key.0.clone()),
        ..Default::default()
    };
    use crate::bedrock::fixture::{Directory, ID};
    let resources = Directory::new()?;
    let mut game = crate::bedrock::Game::new(&s)?;
    game.load_test_packs(&resources.0)?;
    let hub = Hub::new(&s, &QueryInfo::new(&s), &o, Arc::new(game)).await?;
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
    let (tx, mut rx) = mpsc::channel(512);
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
    let mut path = if online_login {
        Some(TestPath::new(address, &mut raw).await?)
    } else {
        None
    };
    let own = TempKey::new();
    let signer = Identity::load(&own.0, "client".into())?;
    let offer = sdp::answer(&raw, &signer, lan, &[]).unwrap();
    let answer = if lan {
        lan::test_exchange(hub.clone(), offer).await?
    } else {
        let (code, answer) = post(address, &offer.sdp).await?;
        assert_eq!(code, 200, "{answer}");
        if online_login {
            assert!(answer.lines().any(|line| line.starts_with("a=candidate:")
                && line.contains(&format!("127.0.0.1 {} typ", address.port()))));
        }
        sdp::Answer {
            sdp: answer,
            trickle: vec![],
        }
    };
    let mut parsed = sdp::Offer::parse(&answer.sdp, true).expect("verify server signature");
    assert!(parsed.key.is_some());
    if let Some(path) = &path {
        parsed.sdp = parsed.sdp.replace(
            &format!("127.0.0.1 {} typ", address.port()),
            &format!("127.0.0.1 {} typ", path.port),
        );
    }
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
    let mut version = vec![0];
    version.extend(protocol.to_be_bytes());
    reliable.send(&Bytes::from(version)).await?;
    let response = timeout(Duration::from_secs(4), rx.recv())
        .await
        .context("NetworkSettings response")?
        .unwrap();
    if protocol < crate::network::PROTOCOL {
        assert_eq!(&response[..], &[0, 5, 2, 0, 0, 0, 1]);
        assert!(hub.game.names().is_empty());
        client.close().await?;
        hub.stop.send_replace(true);
        return Ok(());
    }
    assert_eq!(
        &response[..],
        &[0, 13, 0x8f, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
    );
    let frame = |p: Packet| -> Result<Bytes> {
        let mut frame = vec![0];
        frame.extend(wire::encode(&[p])?);
        Ok(Bytes::from(frame))
    };
    let login = if online_login {
        signer.test_online_login(&hub.game).await?
    } else {
        signer.test_login()
    };
    reliable.send(&frame(login)?).await?;
    let reply = rx.recv().await.context("login response")?;
    let data = wire::decode(&reply[1..])?;
    if lan || online_login {
        assert_eq!(&data[..6], &[5, 2, 0, 0, 0, 0]);
        assert_eq!(wire::split(&data)?[1].0, 6);
        let mut download = Packet::new(8);
        download.uint(1);
        download.string("downloading");
        download.uint(1);
        download.string(&format!("{ID}_1.2.3"));
        reliable.send(&frame(download)?).await?;
        let metadata = batch(&mut rx).await?;
        let (id, mut fields) = wire::split(&metadata)?.pop().unwrap();
        assert_eq!(id, 0x52);
        assert_eq!(fields.string()?, ID);
        assert_eq!(fields.take(4)?, (160 * 1024u32).to_le_bytes());
        assert_eq!(fields.take(4)?, 2u32.to_le_bytes());
        let original = fs::read(resources.0.join("demo.mcpack"))?;
        assert_eq!(fields.take(8)?, (original.len() as u64).to_le_bytes());
        assert_eq!(fields.bytes()?, openssl::sha::sha256(&original));
        assert_eq!(fields.take(2)?, [0, 6]);
        fields.end()?;
        // Request both chunks in one Bedrock batch. Responses are individually
        // framed and the sender must wait for the first SCTP receipt.
        let mut requests = Vec::new();
        for index in 0..2u32 {
            let mut request = Packet::new(0x54);
            request.string(ID);
            request.raw(&index.to_le_bytes());
            requests.push(request);
        }
        let mut data = vec![0];
        data.extend(wire::encode(&requests)?);
        reliable.send(&Bytes::from(data)).await?;
        let mut received = Vec::new();
        for index in 0..2u32 {
            let response = batch(&mut rx).await?;
            assert_eq!(wire::split(&response)?.len(), 1);
            let (id, mut fields) = wire::split(&response)?.pop().unwrap();
            assert_eq!(id, 0x53);
            assert_eq!(fields.string()?, ID);
            assert_eq!(fields.take(4)?, index.to_le_bytes());
            assert_eq!(fields.take(8)?, (received.len() as u64).to_le_bytes());
            received.extend_from_slice(fields.bytes()?);
            fields.end()?;
        }
        anyhow::ensure!(
            received == original,
            "resource pack content changed in transit"
        );
        let mut have = Packet::new(8);
        have.uint(2);
        have.string("downloadingfinished");
        reliable.send(&frame(have)?).await?;
        let reply = rx.recv().await.context("pack stack")?;
        assert_eq!(wire::split(&wire::decode(&reply[1..])?)?[0].0, 7);
        let mut done = Packet::new(8);
        done.uint(3);
        done.string("resourcepackstackfinished");
        if let Some(path) = &path {
            path.limited
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        reliable.send(&frame(done)?).await?;
        let before = batch(&mut rx).await?;
        assert_eq!(before, wire::decode(crate::bedrock::world::BEFORE)?);
        assert_eq!(wire::split(&before)?[0].0, 0x139);
        if let Some(path) = path.as_mut() {
            // StartGame can now be in flight while shapes recovers. The
            // ordered stream must still deliver the full shapes batch first.
            let (lost, next) = (&mut path.recovery).await?;
            assert!(next < lost, "StartGame waited for the lost shapes tail");
        }
        let start = batch(&mut rx).await?;
        // StartGame leads the batch. The three actor property definitions
        // must follow it in order, before the separate registry batch.
        let mut packets = wire::split(&start)?.into_iter();
        let (id, mut game) = packets.next().context("missing StartGame")?;
        assert_eq!(id, 0x0b);
        for kind in ["minecraft:cow", "minecraft:pig", "minecraft:chicken"] {
            let (id, fields) = packets.next().context("missing mob properties")?;
            assert_eq!(id, 0xa5);
            for key in [kind, "minecraft:climate_variant", "minecraft:sound_variant"] {
                assert!(
                    fields
                        .0
                        .windows(key.len())
                        .any(|part| part == key.as_bytes()),
                    "{kind} missing {key}"
                );
            }
        }
        assert!(packets.next().is_none());
        assert_eq!(game.int()?, 1);
        let actor = game.uint()?;
        assert_eq!(actor, 1);
        assert_eq!(game.int()?, i32::from(online_login));
        assert_eq!(
            [game.float()?, game.float()?, game.float()?],
            [0.5, 5.62, 0.5]
        );
        let after = batch(&mut rx).await?;
        assert_eq!(wire::split(&after)?[0].0, 0xa2);
        let state = batch(&mut rx).await?;
        let ids: Vec<_> = wire::split(&state)?.iter().map(|p| p.0).collect();
        assert_eq!(
            ids,
            [0x1d, 0x4c, 0xbb, 0xbc, 0x27, 0x31, 0x31, 0x31, 0x1f, 0x34, 0x91, 0x3f]
        );
        let mut metadata = wire::split(&state)?.remove(4).1;
        assert_eq!(metadata.uint()?, actor);
        assert_eq!(metadata.take(4)?, [4, 0, 7, 7]);
        let flags = metadata.ulong()? >> 1;
        assert_ne!(flags & (1 << 16), 0);
        assert_death_fields(metadata, None)?;
        let (packet_id, mut entry) = wire::split(&state)?.pop().unwrap();
        assert_eq!(packet_id, 0x3f);
        assert_eq!(entry.take(3)?, [1, 1, 0]);
        entry.take(16)?;
        assert_eq!(entry.int()?, actor as i32);
        assert_eq!(entry.string()?, "Tester");
        let mut radius = Packet::new(0x45);
        radius.int(if online_login { 6 } else { 2 });
        radius.raw(&[16]);
        reliable.send(&frame(radius)?).await?;
        let response = batch(&mut rx).await?;
        let packets = wire::split(&response)?;
        assert_eq!(packets[0].0, 0x46);
        assert_eq!(packets[1].0, 0x79);
        let mut chunks = 0;
        let mut spawned = false;
        let expected_chunks = if online_login { 113 } else { 13 };
        while chunks < expected_chunks {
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
                        assert!(!spawned);
                        assert_eq!(chunks, if online_login { 52 } else { 12 });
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
        let released = batch(&mut rx).await?;
        let mut packets = wire::split(&released)?;
        assert_eq!(packets.len(), 1);
        let (id, mut data) = packets.pop().unwrap();
        assert_eq!(id, 0x27);
        assert_eq!(data.uint()?, actor);
        assert_eq!(data.take(4)?, [1, 0, 7, 7]);
        assert_eq!(data.ulong()? >> 1, flags & !(1 << 16));
        assert_eq!(data.0, [0; 3]);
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
        cmd.string("/help msg");
        cmd.string("player");
        cmd.raw(&[0; 16]);
        cmd.string("");
        cmd.raw(&[0; 9]);
        cmd.string("");
        reliable.send(&frame(cmd)?).await?;
        let reply = batch(&mut rx).await?;
        let (_, mut text) = wire::split(&reply)?.pop().unwrap();
        text.take(3)?;
        assert_eq!(
            text.string()?,
            "Send a private message\n/tell <player> <message>\nAliases: w, msg"
        );
        assert_eq!(
            hub.game.targeted(None, "kick", "Tester test complete"),
            "Kicked Tester"
        );
        let data = batch(&mut rx).await?;
        let (id, mut body) = wire::split(&data)?.pop().unwrap();
        assert_eq!(id, 5);
        assert_eq!(body.take(2)?, [0, 0]);
        assert!(body.string()?.contains("test complete"));
        assert_eq!(body.string()?, "");
        body.end()?;
        timeout(Duration::from_secs(2), async {
            while !hub.game.names().is_empty()
                || hub.game.metrics.total().sent <= original.len() as u64
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let traffic = hub.game.metrics.total();
        assert!(
            traffic.sent > original.len() as u64 && traffic.received > 0,
            "missing WebRTC counters: {traffic:?}"
        );
    } else {
        let (id, mut fields) = wire::split(&data)?.pop().unwrap();
        assert_eq!(id, 5);
        fields.take(2)?;
        assert_eq!(fields.string()?, "Login failed");
        assert_eq!(fields.string()?, "");
        fields.end()?;
        assert!(hub.game.names().is_empty());
    }
    client.close().await?;
    hub.stop.send_replace(true);
    Ok(())
}

#[tokio::test]
#[ignore = "requires loopback TCP and UDP"]
async fn outdated_client_receives_rejection_before_close() {
    timeout(
        Duration::from_secs(18),
        exchange(false, crate::network::PROTOCOL - 1, false),
    )
    .await
    .unwrap()
    .unwrap();
}

#[tokio::test]
#[ignore = "requires loopback TCP and UDP"]
async fn http_signed_webrtc_exchange() {
    timeout(
        Duration::from_secs(18),
        exchange(false, crate::network::PROTOCOL, false),
    )
    .await
    .unwrap()
    .unwrap();
}

#[tokio::test]
#[ignore = "requires loopback TCP and UDP"]
async fn http_full_login_with_test_issuer_and_persona() {
    timeout(
        Duration::from_secs(30),
        exchange(false, crate::network::PROTOCOL, true),
    )
    .await
    .unwrap()
    .unwrap();
}

#[tokio::test]
#[ignore = "requires loopback TCP and UDP"]
async fn lan_signed_webrtc_exchange() {
    timeout(
        Duration::from_secs(18),
        exchange(true, crate::network::PROTOCOL, false),
    )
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

async fn join<'a>(
    game: &'a crate::bedrock::Game,
    name: &str,
    id: &str,
) -> Result<crate::bedrock::Session<'a>> {
    use crate::bedrock::Session;
    let key = TempKey::new();
    let signer = Identity::load(&key.0, "test".into())?;
    let mut session = Session::new(game, "127.0.0.1".parse()?, None);
    let login = signer.login_as(name, &format!("38124625-7f52-4360-a41a-2b986307a2{id}"));
    session.receive(&wire::encode(&[login])?).await?;
    for (code, label) in [(2, "downloadingfinished"), (3, "resourcepackstackfinished")] {
        let mut response = Packet::new(8);
        response.uint(code);
        response.string(label);
        session.receive(&wire::encode(&[response])?).await?;
    }
    Ok(session)
}

async fn spawn_player<'a>(
    game: &'a crate::bedrock::Game,
    name: &str,
    id: &str,
    actor: u32,
) -> Result<crate::bedrock::Session<'a>> {
    let mut session = join(game, name, id).await?;
    let mut request = Packet::new(0x45);
    request.int(2);
    request.raw(&[2]);
    session.receive(&wire::encode(&[request])?).await?;
    for _ in 0..4 {
        session.tick();
    }
    let mut ack = Packet::new(0x71);
    ack.uint(actor);
    session.receive(&wire::encode(&[ack])?).await?;
    Ok(session)
}

#[tokio::test]
async fn private_commands_use_only_target_inbox() -> Result<()> {
    let settings = Settings::parse("xbox-auth=off").unwrap();
    let game = crate::bedrock::Game::new(&settings)?;
    let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut bob = spawn_player(&game, "Bob Two", "b2", 2).await?;
    let mut bobby = spawn_player(&game, "Bobby Two", "b3", 3).await?;
    for s in [&mut alice, &mut bob, &mut bobby] {
        s.tick();
        s.tick();
    }
    let mut msg = Packet::new(9);
    msg.raw(&[0, 1, 1]);
    msg.string("Fake");
    msg.string("/w Bob hello");
    msg.raw(&[0; 3]);
    let reply = alice.receive(&wire::encode(&[msg])?).await?;
    assert_eq!(
        reply[0].0,
        crate::bedrock::chat::raw("§7§oYou whisper to Bob Two: hello").0
    );
    assert_eq!(
        bob.tick()[0].0,
        crate::bedrock::chat::raw("§7§oAlice whispers to you: hello").0
    );
    assert!(bobby.tick().is_empty());
    assert!(alice.tick().is_empty());
    assert!(game
        .targeted(Some("Alice"), "msg", "Alice test")
        .contains("yourself"));
    assert!(game
        .targeted(Some("Alice"), "kick", "Bob")
        .contains("permission"));
    assert!(game
        .targeted(Some("Alice"), "title", "Bob title hi")
        .contains("permission"));
    assert!(bob.take_final().is_none());
    assert!(game
        .targeted(None, "title", "\"Bob Two\" actionbar hello")
        .contains("Bob Two"));
    let title = bob.tick();
    assert_eq!(title[0].0, b"\x58\x08\x05hello\0\0\0\0\0\0");
    assert!(bobby.tick().is_empty());
    assert!(alice.tick().is_empty());
    Ok(())
}

#[tokio::test]
async fn mode_changes_sync_and_restore() -> Result<()> {
    use crate::bedrock::Game;
    let mut settings = Settings::parse("xbox-auth=off\ngamemode=survival").unwrap();
    let profiles = TempKey::new();
    {
        let mut game = Game::new(&settings)?;
        game.open_profiles(&profiles.0, Default::default())?;
        let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
        let mut bob = spawn_player(&game, "Bob", "b2", 2).await?;
        alice.tick();
        bob.tick();
        let mut change = Packet::new(0x3e);
        change.int(1);
        let rollback = bob.receive(&wire::encode(&[change])?).await?;
        assert_eq!(rollback.len(), 3);
        assert_eq!(rollback[0].0, [0x3e, 0]);
        assert!(game.gamemode(None, "v bob").contains("Spectator"));
        assert_eq!(alice.tick()[0].0, [0x0e, 4]);
        let spectator = bob.tick();
        assert_eq!(spectator[0].0, [0x3e, 2]);
        assert_eq!(&spectator[1].0[..2], &[0xbb, 1]);
        assert_eq!(&spectator[3].0[..2], &[0x91, 1]);
        assert!(alice.tick().is_empty());
        assert!(bob.tick().is_empty());
        assert!(game.gamemode(None, "c Bob").contains("Creative"));
        assert_eq!(alice.tick()[0].0[0], 0x0c);
        bob.tick();
        assert!(game.gamemode(None, "2 Bob").contains("Adventure"));
        assert_eq!(alice.tick()[0].0, [0x97, 1, 4, 4, 0]);
        assert_eq!(bob.tick()[0].0, [0x3e, 4]);
        assert_eq!(alice.start_game().0[3], 0);
    }
    for (force, expected) in [(false, 4), (true, 0)] {
        settings.force_mode = force;
        let mut game = Game::new(&settings)?;
        game.open_profiles(&profiles.0, Default::default())?;
        let mut bob = join(&game, "Bob", "b2").await?;
        assert_eq!(bob.start_game().0[3], expected);
    }
    fs::remove_dir_all(&profiles.0)?;
    Ok(())
}

fn place_block(wrapper: &[u8], x: i32) -> Packet {
    let mut place = Packet::new(0x1e);
    place.raw(&[0, 0, 2, 0, 0, 1]); // header, use item, empty predicted list, click block
    for c in [x, 3, 0] {
        place.int(c)
    }
    place.raw(&[1, 0, 0]); // top face, slot zero, main hand
    place.raw(wrapper);
    for f in [1.5, 5.62, 1.0, 0.5, 1.0, 0.5] {
        place.float(f)
    }
    place.uint(crate::bedrock::world::GRASS_BLOCK as u32);
    place.raw(&[1, 0]);
    place
}

#[tokio::test]
async fn hoe_updates_clicked_grass_for_both_players() -> Result<()> {
    let game =
        crate::bedrock::Game::new(&Settings::parse("xbox-auth=off\ngamemode=survival").unwrap())?;
    let mut player = spawn_player(&game, "Builder", "a1", 1).await?;
    let mut other = spawn_player(&game, "Observer", "b2", 2).await?;
    player.tick();
    other.tick();
    game.targeted(None, "give", "Builder iron_hoe 1");
    let updates = player.tick();
    let hand = &updates.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let click = wire::encode(&[place_block(&hand[2..hand.len() - 3], 3)])?;
    let result = player.receive(&click).await?;
    let update = result.iter().find(|p| p.0[0] == 0x15).unwrap();
    assert_eq!(&update.0[..4], &[0x15, 6, 6, 0]);
    assert_ne!(
        wire::Reader(&update.0[4..]).uint()?,
        crate::bedrock::world::GRASS_BLOCK as u32
    );
    assert!(result.iter().any(|p| p.0[0] == 0x32));
    assert!(other.tick().iter().any(|p| p.0 == update.0));
    assert!(!player.tick().iter().any(|p| p.0[0] == 0x15));
    Ok(())
}

#[tokio::test]
async fn survival_diamond_ore_drops_one_stack_and_xp_once() -> Result<()> {
    let game =
        crate::bedrock::Game::new(&Settings::parse("xbox-auth=off\ngamemode=survival").unwrap())?;
    let mut player = spawn_player(&game, "Miner", "a1", 1).await?;
    player.tick();
    game.targeted(None, "give", "Miner diamond_ore 1");
    let updates = player.tick();
    let hand = &updates.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let place = wire::encode(&[place_block(&hand[2..hand.len() - 3], 3)])?;
    player.receive(&place).await?;
    game.targeted(None, "give", "Miner iron_pickaxe 1");
    game.targeted(None, "enchant", "Miner fortune 3");
    player.tick();
    let pos = [3, 4, 0];
    player.receive(&mining_input(&[(0, pos)])?).await?;
    for _ in 0..15 {
        game.tick_entities();
    }
    let finish = mining_input(&[(27, pos), (26, pos)])?;
    let packets = player.receive(&finish).await?;
    assert!(packets.iter().any(|p| p.0.starts_with(&[0x15, 6, 8, 0])));
    let packets = player.tick();
    let mut loot = packets.iter().filter(|p| p.0[0] == 0x0f);
    let mut stack = wire::Reader(&loot.next().unwrap().0[1..]);
    stack.int()?;
    stack.uint()?;
    let id = i16::from_le_bytes(stack.take(2)?.try_into()?);
    assert_eq!(id, 306); // minecraft:diamond in protocol 2259
    assert!((1..=4).contains(&u16::from_le_bytes(stack.take(2)?.try_into()?)));
    assert!(loot.next().is_none());
    assert_eq!(
        packets
            .iter()
            .filter(|p| p.0[0] == 0x0d && p.0.windows(16).any(|s| s == b"minecraft:xp_orb"))
            .count(),
        1
    );
    player.receive(&finish).await?;
    assert!(!player.tick().iter().any(|p| matches!(p.0[0], 0x0f | 0x0d)));
    Ok(())
}

#[tokio::test]
async fn survival_placement_consumes_only_after_success() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut player = spawn_player(&game, "Builder", "a1", 1).await?;
    player.tick();
    assert!(game
        .targeted(Some("Builder"), "give", "Builder dirt 2")
        .contains("permission"));
    assert!(game
        .targeted(None, "give", "Builder dirt 2")
        .contains("Gave 2"));
    let updates = player.tick();
    assert_eq!(updates[0].0[0], 0x31);
    let equipment = &updates[2].0;
    assert_eq!(equipment[0], 0x1f);
    let wrapper = &equipment[2..equipment.len() - 3];
    let place = wire::encode(&[place_block(wrapper, 3)])?;
    let response = player.receive(&place).await?;
    assert_eq!(&response[0].0[..5], &[0x32, 0, 0, 0, 0]);
    assert_eq!(&response[0].0[7..9], &[1, 0]);
    assert!(game
        .targeted(None, "clear", "Builder dirt 0")
        .contains("Found 1"));
    assert_eq!(response[1].0[0], 0x15);
    assert!(!player.tick().iter().any(|p| p.0[0] == 0x15));
    let rejected = player.receive(&place).await?;
    assert!(!player.tick().iter().any(|p| p.0[0] == 0x7b));
    assert_eq!(rejected[0].0[0], 0x15);
    assert_eq!(&rejected[1].0[7..9], &[1, 0]);
    assert!(game
        .targeted(None, "clear", "Builder dirt 0")
        .contains("Found 1"));
    let second = wire::encode(&[place_block(wrapper, 4)])?;
    let last = player.receive(&second).await?;
    assert_eq!(&last[0].0[5..9], &[0; 4]);
    assert!(game
        .targeted(None, "clear", "Builder dirt 0")
        .contains("Found 0"));
    let forged = player
        .receive(&wire::encode(&[place_block(wrapper, 5)])?)
        .await?;
    assert_eq!(forged[0].0[0], 0x15);
    assert_eq!(&forged[1].0[5..9], &[0; 4]);
    assert!(game
        .targeted(None, "give", "Builder dirt 4")
        .contains("Gave 4"));
    assert!(game
        .targeted(None, "clear", "Builder")
        .contains("Cleared 4"));
    Ok(())
}

#[tokio::test]
async fn two_player_visibility_and_disconnect() -> Result<()> {
    use crate::bedrock::Game;
    let settings = Settings::parse("xbox-auth=off\ngamemode=creative").unwrap();
    let profiles = TempKey::new();
    let mut game = Game::new(&settings)?;
    game.open_profiles(&profiles.0, Default::default())?;
    let mut sessions = Vec::new();
    for (name, id, actor) in [("Alice", "a1", 1), ("Bob", "b2", 2)] {
        let session = spawn_player(&game, name, id, actor).await?;
        sessions.push(session);
    }
    let mut bob = sessions.pop().unwrap();
    let mut alice = sessions.pop().unwrap();
    drop(sessions);
    assert_eq!(game.names(), ["Alice", "Bob"]);
    for session in [&mut alice, &mut bob] {
        let packets = session.tick();
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x3f).count(), 2);
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x0c).count(), 1);
        assert!(session.tick().is_empty());
    }
    let mut input = Packet::new(0x90);
    for value in [10.0, 20.0, 1.5, 5.62, 1.0, 0.0, 0.0, 20.0] {
        input.float(value)
    }
    input.raw(&[0; 58]);
    bob.receive(&wire::encode(&[input])?).await?;
    let update = alice.tick();
    assert_eq!(update.len(), 1);
    assert_eq!(&update[0].0[..2], &[0x13, 2]);
    assert!(alice.tick().is_empty());
    let mut create = Packet::new(0x93);
    create.uint(1);
    create.int(-1);
    create.uint(2);
    create.raw(&[12, 14, 0, 1, 0, 0, 32, 60, 0, 50]);
    create.raw(&(-1i32).to_le_bytes());
    create.raw(&[28, 0, 0]);
    create.raw(&[0; 9]);
    let response = bob.receive(&wire::encode(&[create])?).await?;
    assert_eq!(&response[0].0[..4], &[0x94, 1, 1, 0]);
    let change = alice.tick();
    assert_eq!(change.len(), 1);
    assert_eq!(&change[0].0[..2], &[0x1f, 2]);
    assert_eq!(&change[0].0[4..6], &[32, 0]);
    assert!(alice.tick().is_empty());
    // Place the selected block next to the players and check both clients.
    let wrapper = &change[0].0[2..change[0].0.len() - 3];
    let place = place_block(wrapper, 3);
    let immediate = bob.receive(&wire::encode(&[place])?).await?;
    let added = alice.tick();
    assert_eq!(added.len(), 3);
    assert_eq!(immediate.len(), 1);
    assert_eq!(immediate[0].0, added[0].0);
    assert_eq!(&added[1].0[..3], &[0x2c, 1, 2]);
    let local = bob.tick();
    assert_eq!(local.len(), 1);
    assert_eq!(local[0].0, added[2].0);
    let mut r = wire::Reader(&added[0].0);
    assert_eq!(r.uint()?, 0x15);
    assert_eq!([r.int()?, r.int()?, r.int()?], [3, 4, 0]);
    let placed = r.uint()?;
    assert_sound(&added[2], "place", [3., 4., 0.], placed as i32)?;
    assert_ne!(placed, crate::bedrock::world::AIR as u32);
    // PREDICT_DESTROY_BLOCK embedded in a PlayerAuthInput.
    let mut destroy = Packet::new(0x90);
    for value in [0.0, 0.0, 1.5, 5.62, 1.0, 0.0, 0.0, 0.0] {
        destroy.float(value)
    }
    destroy.raw(&[0; 27]); // flags, modes, interaction rotation, tick, delta, no item data or request
    destroy.raw(&[1, 1]);
    for value in [26, 3, 4, 0, 1] {
        destroy.int(value)
    }
    destroy.raw(&[0; 30]);
    let broken = bob.receive(&wire::encode(&[destroy])?).await?;
    let changes = alice.tick();
    assert_eq!(broken.len(), 2);
    assert_eq!(changes.len(), 3);
    // This PlayerAuthInput also reset Bob's rotation.
    assert_eq!(&changes[2].0[..2], &[0x13, 2]);
    assert_eq!(broken[0].0, changes[0].0);
    assert_eq!(broken[1].0, changes[1].0);
    assert_break(&broken[1], [3.5, 4.5, 0.5], placed as i32)?;
    assert!(!bob.tick().iter().any(|p| matches!(p.0[0], 0x15 | 0x19)));
    let mut r = wire::Reader(&changes[0].0);
    assert_eq!(r.take(4)?, [0x15, 6, 8, 0]);
    assert_eq!(r.uint()?, crate::bedrock::world::AIR as u32);
    game.save()?;
    assert!(profiles.0.join("bob.dat").is_file());
    let mut select = Packet::new(0x1f);
    select.uint(2);
    select.raw(&[0; 8]);
    select.raw(&[6, 6, 0]);
    bob.receive(&wire::encode(&[select])?).await?;
    let mut move_again = Packet::new(0x90);
    for value in [12.0, 30.0, -3.0, 6.62, 17.0, 0.0, 0.0, 30.0] {
        move_again.float(value)
    }
    move_again.raw(&[0; 58]);
    bob.receive(&wire::encode(&[move_again])?).await?;
    drop(bob);
    let removed = alice.tick();
    assert_eq!(removed[0].0, [0x0e, 4]);
    assert_eq!(&removed[1].0[..4], &[0x3f, 1, 0, 1]);
    assert_eq!(game.names(), ["Alice"]);
    drop(alice);
    drop(game);
    let mut game = Game::new(&settings)?;
    game.open_profiles(&profiles.0, Default::default())?;
    let mut bob = join(&game, "BOB", "b2").await?;
    let start = bob.start_game();
    let mut r = wire::Reader(&start.0);
    assert_eq!(r.take(4)?, [11, 2, 1, 2]);
    for expected in [-3.0, 6.62, 17.0, 12.0, 30.0] {
        assert_eq!(r.float()?, expected)
    }
    let packets = bob.initial();
    let inv = packets.iter().find(|p| p.0[0] == 0x31).unwrap();
    assert_eq!(&inv.0[3..3 + wrapper.len()], wrapper);
    let hand = packets.iter().find(|p| p.0[0] == 0x1f).unwrap();
    assert!(hand.0.ends_with(&[6, 6, 0]));
    let mut request = Packet::new(0x45);
    request.raw(&[4, 2]);
    bob.receive(&wire::encode(&[request])?).await?;
    let chunks = bob.tick();
    assert_eq!(&chunks[0].0[..3], &[0x3a, 1, 2]); // -1, +1
    drop(bob);
    fs::remove_dir_all(&profiles.0)?;
    Ok(())
}

#[tokio::test]
async fn drop_and_pickup_share_actor_and_respect_delay() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    assert!(game
        .targeted(None, "give", "Alice dirt 3")
        .contains("Gave 3"));
    a.tick();
    b.tick();
    let mut request = Packet::new(0x93);
    request.uint(1);
    request.int(-1);
    request.uint(1);
    request.raw(&[3, 3, 2, 12, 0, 0]);
    request.raw(&1i32.to_le_bytes());
    request.raw(&[0; 6]);
    let response = a.receive(&wire::encode(&[request])?).await?;
    assert_eq!(response[0].0[3], 0);
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 1"));
    for s in [&mut a, &mut b] {
        let first = s.tick();
        let item = first.iter().find(|p| p.0[0] == 0xf).unwrap();
        assert_eq!(&item.0[..3], &[15, 6, 3]);
        assert_eq!(&item.0[5..10], &[2, 0, 0, 1, 2]);
        assert!(s.tick().is_empty());
    }
    // Walk Bob to the landing location. Ticking two viewers does not advance time.
    let mut input = Packet::new(0x90);
    for f in [0., 0., 0.5, 5.62, 4., 0., 0., 0.] {
        input.float(f)
    }
    input.raw(&[0; 58]);
    b.receive(&wire::encode(&[input])?).await?;
    for _ in 0..39 {
        game.tick_entities();
    }
    for s in [&mut a, &mut b] {
        let packets = s.tick();
        let movement = packets.iter().find(|p| p.0[0] == 0x12).unwrap();
        assert_eq!(&movement.0[..3], &[0x12, 3, 1]);
        assert_eq!(&movement.0[7..11], &4f32.to_le_bytes());
    }
    assert!(game
        .targeted(None, "clear", "Bob dirt 0")
        .contains("Found 0"));
    game.tick_entities();
    for s in [&mut a, &mut b] {
        let packets = s.tick();
        assert!(packets.iter().any(|p| p.0 == [0x11, 3, 2]));
        assert!(packets.iter().any(|p| p.0 == [0x0e, 6]));
    }
    for _ in 0..20 {
        game.tick_entities();
    }
    assert!(game
        .targeted(None, "clear", "Bob dirt 0")
        .contains("Found 2"));
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 1"));
    Ok(())
}

#[tokio::test]
async fn merged_drops_sync_to_both_viewers_and_are_picked_up_once() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    game.targeted(None, "give", "Alice dirt 5");
    a.tick();
    b.tick();
    let mut request = Packet::new(0x93);
    request.uint(1);
    request.int(-1);
    request.uint(2);
    for n in [2, 3] {
        request.raw(&[3, 3, n, 12, 0, 0]);
        request.raw(&1i32.to_le_bytes());
        request.raw(&[0]);
    }
    request.raw(&[0; 5]);
    assert_eq!(a.receive(&wire::encode(&[request])?).await?[0].0[3], 0);
    for s in [&mut a, &mut b] {
        assert_eq!(s.tick().iter().filter(|p| p.0[0] == 0xf).count(), 2);
    }
    game.tick_entities();
    for s in [&mut a, &mut b] {
        let packets = s.tick();
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x0e).count(), 2);
        assert!(!packets.iter().any(|p| p.0[0] == 0x11));
        let mut added = packets.iter().filter(|p| p.0[0] == 0x0f);
        let item = added.next().unwrap();
        assert_eq!(&item.0[..3], &[15, 8, 4]);
        assert_eq!(&item.0[5..7], &[5, 0]);
        assert!(added.next().is_none());
    }
    game.targeted(None, "tp", "Bob 0.5 4 4");
    for _ in 0..38 {
        game.tick_entities();
    }
    assert!(game
        .targeted(None, "clear", "Bob dirt 0")
        .contains("Found 0"));
    game.tick_entities();
    for s in [&mut a, &mut b] {
        let packets = s.tick();
        assert_eq!(packets.iter().filter(|p| p.0 == [0x11, 4, 2]).count(), 1);
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x0e).count(), 1);
    }
    assert!(game
        .targeted(None, "clear", "Bob dirt 0")
        .contains("Found 5"));
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 0"));
    Ok(())
}

fn assert_break(packet: &Packet, pos: [f32; 3], block: i32) -> Result<()> {
    let mut r = wire::Reader(&packet.0);
    assert_eq!(r.uint()?, 0x19);
    assert_eq!(r.int()?, 2001);
    assert_eq!([r.float()?, r.float()?, r.float()?], pos);
    assert_eq!(r.int()?, block);
    r.end()
}

fn block_action(actor: u32, action: i32, pos: [i32; 3]) -> Result<Vec<u8>> {
    let mut p = Packet::new(0x24);
    p.uint(actor);
    p.int(action);
    for n in pos {
        p.int(n)
    }
    p.raw(&[0; 3]);
    p.int(1);
    wire::encode(&[p])
}

fn mining_input(actions: &[(i32, [i32; 3])]) -> Result<Vec<u8>> {
    let mut p = Packet::new(0x90);
    for n in [0., 0., 0.5, 5.62, 0.5, 0., 0., 0.] {
        p.float(n);
    }
    p.raw(&[0; 27]);
    p.raw(&[1]);
    p.uint(actions.len() as u32);
    for &(action, [x, y, z]) in actions {
        for n in [action, x, y, z, 1] {
            p.int(n);
        }
    }
    p.raw(&[0; 30]);
    wire::encode(&[p])
}

fn level_data(packets: &[Packet], id: i32) -> Result<Vec<i32>> {
    let mut data = Vec::new();
    for packet in packets.iter().filter(|p| p.0[0] == 0x19) {
        let mut r = wire::Reader(&packet.0[1..]);
        if r.int()? == id {
            r.take(12)?;
            data.push(r.int()?);
            r.end()?;
        }
    }
    Ok(data)
}

fn assert_sound(packet: &Packet, sound: &str, pos: [f32; 3], extra: i32) -> Result<()> {
    let mut r = wire::Reader(&packet.0);
    assert_eq!(r.uint()?, 0x7b);
    assert_eq!(r.string()?, sound);
    assert_eq!([r.float()?, r.float()?, r.float()?], pos);
    assert_eq!(r.int()?, extra);
    assert_eq!(r.string()?, ":");
    assert_eq!(r.take(2)?, [0, 0]);
    assert_eq!(r.take(8)?, [255; 8]);
    assert!(!r.flag()?);
    r.end()
}

#[tokio::test]
async fn mining_punch_tracks_face_cadence_and_viewers() -> Result<()> {
    use crate::bedrock::world::GRASS_BLOCK;
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    let pos = [3, 3, 0];
    a.receive(&mining_input(&[(0, pos)])?).await?;
    for tick in 1..=11 {
        if tick == 2 {
            let mut face = Packet::new(0x24);
            face.raw(&[1, 36, 6, 6, 0, 0, 0, 0, 10]); // CRACK_BREAK, east
            a.receive(&wire::encode(&[face])?).await?;
        }
        if tick == 7 {
            a.receive(&block_action(1, 1, pos)?).await?;
        }
        game.tick_entities();
        for (player, observer) in [(&mut a, false), (&mut b, true)] {
            let packets = player.tick();
            let hit = matches!(tick, 1 | 6);
            let face = if tick == 1 { 1 } else { 5 };
            assert_eq!(
                level_data(&packets, 2014)?,
                if hit {
                    vec![GRASS_BLOCK | (face << 24)]
                } else {
                    vec![]
                }
            );
            assert_eq!(packets.iter().any(|p| p.0[0] == 0x2c), observer && hit);
            let sounds: Vec<_> = packets.iter().filter(|p| p.0[0] == 0x7b).collect();
            assert_eq!(sounds.len(), usize::from(hit));
            if hit {
                assert_sound(sounds[0], "hit", [3., 3., 0.], GRASS_BLOCK)?;
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn mining_speed_changes_preserve_progress_and_limit_predictions() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    a.tick();
    let pos = [3, 3, 0];
    let start = block_action(1, 0, pos)?;
    let finish = block_action(1, 26, pos)?;
    a.receive(&start).await?;
    assert_eq!(level_data(&a.tick(), 3600)?, [65535 / 18]);
    for _ in 0..9 {
        game.tick_entities();
    }
    game.targeted(None, "effect", "Alice haste infinite");
    game.tick_entities();
    assert_eq!(level_data(&a.tick(), 3602)?, [(65535. * 1.44 / 18.) as i32]);
    for _ in 0..5 {
        game.tick_entities();
    }
    // 9 normal + 6 boosted ticks are still just short of a full break.
    assert!(a.receive(&finish).await?.is_empty());
    game.tick_entities();
    assert_eq!(level_data(&a.tick(), 2001)?.len(), 1);
    game.targeted(None, "effect", "Alice clear");
    game.targeted(None, "effect", "Alice mining_fatigue infinite");
    let next = [4, 3, 0];
    a.receive(&block_action(1, 0, next)?).await?;
    assert_eq!(level_data(&a.tick(), 3600)?, [(65535. * 0.21 / 18.) as i32]);
    for _ in 0..18 {
        game.tick_entities();
    }
    let early = a.receive(&block_action(1, 26, next)?).await?;
    assert_eq!(early.len(), 1);
    assert_eq!(early[0].0[0], 0x15);
    assert!(level_data(&a.tick(), 2001)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn survival_prediction_waits_for_server_ticks_without_restoring_grass() -> Result<()> {
    use crate::bedrock::world::{AIR, GRASS_BLOCK};
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    let pos = [3, 3, 0];
    a.receive(&mining_input(&[(0, pos)])?).await?;
    for _ in 0..15 {
        game.tick_entities();
    }
    // Bedrock repeats CONTINUE immediately before PREDICT. A release or
    // duplicate prediction must not undo the submitted break.
    let finish = mining_input(&[(27, pos), (26, pos)])?;
    assert!(a.receive(&finish).await?.is_empty());
    assert!(a.receive(&finish).await?.is_empty());
    a.receive(&mining_input(&[(2, pos), (27, [4, 3, 0])])?)
        .await?;
    for _ in 0..2 {
        game.tick_entities();
        for s in [&mut a, &mut b] {
            assert!(s.tick().iter().all(|p| !matches!(p.0[0], 0x15 | 0x0f)));
        }
    }
    game.tick_entities();
    for s in [&mut a, &mut b] {
        let packets = s.tick();
        let mut updates = packets.iter().filter(|p| p.0[0] == 0x15);
        let mut r = wire::Reader(&updates.next().unwrap().0[1..]);
        assert_eq!([r.int()?, r.int()?, r.int()?], pos);
        assert_eq!(r.uint()?, AIR as u32);
        assert!(updates.next().is_none());
        let effects: Vec<_> = packets
            .iter()
            .filter(|p| p.0[0] == 0x19 && wire::Reader(&p.0[1..]).int().ok() == Some(2001))
            .collect();
        assert_eq!(effects.len(), 1);
        assert_break(effects[0], [3.5, 3.5, 0.5], GRASS_BLOCK)?;
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x0f).count(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn early_mining_rechecks_tool_and_corrects_only_the_miner() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    let pos = [3, 3, 0];
    let start = block_action(1, 0, pos)?;
    let finish = block_action(1, 26, pos)?;
    // Five ticks short is outside the queue. Keep the authoritative reply.
    a.receive(&start).await?;
    for _ in 0..13 {
        game.tick_entities();
    }
    let rejected = a.receive(&finish).await?;
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].0[0], 0x15);
    a.receive(&start).await?;
    for _ in 0..14 {
        game.tick_entities();
    }
    assert!(a.receive(&finish).await?.is_empty());
    assert!(game
        .targeted(None, "give", "Alice iron_shovel")
        .contains("Gave 1"));
    for _ in 0..5 {
        game.tick_entities();
    }
    let miner = a.tick();
    assert_eq!(miner.iter().filter(|p| p.0 == rejected[0].0).count(), 1);
    assert!(!miner.iter().any(|p| p.0[0] == 0x0f));
    assert!(!b.tick().iter().any(|p| matches!(p.0[0], 0x15 | 0x0f)));
    assert!(!a.tick().iter().any(|p| p.0[0] == 0x15));
    Ok(())
}

#[tokio::test]
async fn consecutive_shovel_predictions_do_not_double_count_ticks_or_lose_tool() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    assert!(game
        .targeted(None, "give", "Alice iron_shovel")
        .contains("Gave 1"));
    a.tick();
    // An iron shovel needs three grounded ticks per grass block.
    let first = [3, 3, 0];
    let next = [5, 3, 0]; // keep drops out of merging range
    a.receive(&mining_input(&[(0, first)])?).await?;
    game.tick_entities();
    game.tick_entities();
    assert!(a
        .receive(&mining_input(&[(26, first), (27, next)])?)
        .await?
        .is_empty());
    game.tick_entities();
    assert_eq!(a.tick().iter().filter(|p| p.0[0] == 0x15).count(), 1);
    game.tick_entities();
    game.tick_entities();
    assert!(a.receive(&mining_input(&[(26, next)])?).await?.is_empty());
    game.tick_entities();
    let packets = a.tick();
    assert_eq!(packets.iter().filter(|p| p.0[0] == 0x15).count(), 1);
    assert_eq!(packets.iter().filter(|p| p.0[0] == 0x0f).count(), 1);
    Ok(())
}

#[tokio::test]
async fn mining_cracks_abort_and_single_drop() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    let grass = [3, 3, 0];
    let start = block_action(1, 0, grass)?;
    let finish = block_action(1, 26, grass)?;
    let event = |packets: Vec<Packet>| -> Result<i32> {
        let packet = packets.iter().find(|p| p.0[0] == 0x19).unwrap();
        wire::Reader(&packet.0[1..]).int()
    };
    a.receive(&start).await?;
    assert_eq!(event(a.tick())?, 3600);
    assert_eq!(event(b.tick())?, 3600);
    a.receive(&block_action(1, 1, grass)?).await?;
    assert_eq!(event(b.tick())?, 3601);
    for _ in 0..20 {
        game.tick_entities()
    }
    assert_eq!(a.receive(&finish).await?[0].0[0], 0x15);
    a.receive(&start).await?;
    for _ in 0..8 {
        game.tick_entities()
    }
    assert_eq!(a.receive(&finish).await?[0].0[0], 0x15);
    a.receive(&start).await?;
    b.receive(&block_action(2, 0, grass)?).await?;
    for _ in 0..18 {
        game.tick_entities()
    }
    let broken = a.receive(&finish).await?;
    assert_eq!(broken.len(), 2);
    assert_eq!(broken[0].0[0], 0x15);
    assert_break(
        &broken[1],
        [3.5, 3.5, 0.5],
        crate::bedrock::world::GRASS_BLOCK,
    )?;
    let stale = b.receive(&block_action(2, 26, grass)?).await?;
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].0[0], 0x15);
    for (s, expected) in [(&mut a, 0), (&mut b, 1)] {
        let packets = s.tick();
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x0f).count(), 1);
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x15).count(), expected);
        assert_eq!(
            packets.iter().filter(|p| p.0 == broken[1].0).count(),
            expected
        );
    }
    // Stand over the hole for the 10-tick pickup delay.
    let mut input = Packet::new(0x90);
    for f in [0., 0., 3.5, 5.62, 0.5, 0., 0., 0.] {
        input.float(f)
    }
    input.raw(&[0; 58]);
    a.receive(&wire::encode(&[input])?).await?;
    for _ in 0..9 {
        game.tick_entities()
    }
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 0"));
    game.tick_entities();
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 1"));
    let bedrock = [1, 0, 0];
    a.receive(&block_action(1, 0, bedrock)?).await?;
    for _ in 0..200 {
        game.tick_entities()
    }
    assert_eq!(
        a.receive(&block_action(1, 26, bedrock)?).await?[0].0[0],
        0x15
    );
    Ok(())
}

#[tokio::test]
async fn world_clock_and_difficulty_follow_global_ticks() -> Result<()> {
    let settings = Settings::parse("xbox-auth=off\ndifficulty=easy").unwrap();
    let game = crate::bedrock::Game::new(&settings)?;
    let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut bob = spawn_player(&game, "Bob", "b2", 2).await?;
    alice.tick();
    bob.tick();
    assert!(game
        .targeted(Some("Alice"), "time", "stop")
        .contains("permission"));
    assert!(game
        .targeted(Some("Bob"), "difficulty", "h")
        .contains("permission"));
    assert_eq!(game.targeted(None, "time", "query"), "Time is 0");
    assert_eq!(alice.start_game().0[39], 2);
    for _ in 0..199 {
        game.tick_entities();
    }
    assert!(alice.tick().is_empty());
    game.tick_entities();
    assert_eq!(alice.tick()[0].0, [10, 0x90, 3]);
    game.targeted(None, "time", "stop");
    game.targeted(None, "time", "set night");
    game.targeted(None, "time", "add 4");
    game.targeted(None, "difficulty", "H");
    game.tick_entities();
    assert_eq!(game.targeted(None, "time", "query"), "Time is 13004");
    for player in [&mut alice, &mut bob] {
        let packets = player.tick();
        assert_eq!(packets.len(), 2);
        let mut r = wire::Reader(&packets[0].0);
        assert_eq!(r.uint()?, 10);
        assert_eq!(r.int()?, 13004);
        assert_eq!(packets[1].0, [0x3c, 3]);
        assert!(player.tick().is_empty());
    }
    let mut late = join(&game, "Carol", "c3").await?;
    let start = late.start_game();
    let mut r = wire::Reader(&start.0[39..]);
    assert_eq!(r.int()?, 3);
    r.take(8)?;
    assert_eq!(r.int()?, 13004);
    game.targeted(None, "time", "start");
    game.tick_entities();
    assert_eq!(game.targeted(None, "time", "query"), "Time is 13005");
    Ok(())
}

#[tokio::test]
async fn teleports_update_viewers_and_discard_old_movement() -> Result<()> {
    let settings = Settings::parse("xbox-auth=off").unwrap();
    let game = crate::bedrock::Game::new(&settings)?;
    let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut bob = spawn_player(&game, "Bob Two", "b2", 2).await?;
    alice.tick();
    bob.tick();

    assert!(game
        .targeted(Some("Alice"), "tp", "Bob")
        .contains("permission"));
    for args in [
        "Bob",
        "Bob 1 nan 2",
        "Bob -inf ~ ~",
        "Bob absent",
        "Bob 1 2 3 4 5 6",
    ] {
        assert!(!game.targeted(None, "tp", args).starts_with("Teleported"));
    }
    assert!(bob.tick().is_empty());
    let movement = |x, y, z| {
        let mut p = Packet::new(0x90);
        for value in [0.0, 0.0, x, y, z, 0.0, 0.0, 0.0] {
            p.float(value)
        }
        p.raw(&[0; 58]);
        wire::encode(&[p])
    };
    assert!(game
        .targeted(None, "teleport", r#""Bob Two" ~5 ~1 ~-0.5 60 -30"#)
        .starts_with("Teleported Bob Two"));
    let old = movement(0.5, 5.62, 0.5)?;
    bob.receive(&old).await?;
    for packets in [bob.tick(), alice.tick()] {
        assert_eq!(packets.len(), 1);
        let mut r = wire::Reader(&packets[0].0);
        assert_eq!(r.take(2)?, [0x13, 2]);
        for value in [5.5, 6.62, 0.0, -30.0, 60.0, 60.0] {
            assert!((r.float()? - value).abs() < 0.0001);
        }
        assert_eq!(r.take(4)?, [2, 0, 0, 1]);
        assert_eq!(r.take(9)?, [0; 9]);
        r.end()?;
    }
    bob.receive(&old).await?;
    assert!(alice.tick().is_empty());
    bob.receive(&movement(6.0, 6.62, 0.0)?).await?;
    assert_eq!(alice.tick()[0].0[26], 0);
    bob.receive(&old).await?;
    assert_eq!(alice.tick()[0].0[26], 0);

    for x in ["30000000", "-30000000"] {
        assert!(game
            .targeted(None, "tp", &format!("bo {x} 4 10"))
            .starts_with("Teleported"));
        let packets = bob.tick();
        assert_eq!(packets[0].0[0], 0x79);
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0x3a).count(), 4);
    }
    assert_eq!(alice.tick()[0].0[0], 0x0e);
    assert_eq!(
        game.targeted(None, "tp", "bo al"),
        "Teleported Bob Two to Alice"
    );
    assert_eq!(bob.tick()[0].0[0], 0x79);
    assert_eq!(alice.tick()[0].0[0], 0x0c);
    Ok(())
}

#[tokio::test]
async fn spawn_points_sync_and_persist_without_moving_existing_players() -> Result<()> {
    let settings = Settings::parse("xbox-auth=off").unwrap();
    let profiles = TempKey::new();
    let mut game = crate::bedrock::Game::new(&settings)?;
    game.open_profiles(&profiles.0, Default::default())?;
    let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
    alice.tick();
    assert!(game
        .targeted(Some("Alice"), "setworldspawn", "")
        .contains("permission"));
    assert!(game
        .targeted(None, "setworldspawn", "")
        .starts_with("Usage"));
    assert_eq!(
        game.targeted(None, "setworldspawn", "-20.25 10 30"),
        "Set world spawn to -21, 10, 30"
    );
    let packets = alice.tick();
    assert_eq!(packets.len(), 1);
    let mut r = wire::Reader(&packets[0].0);
    assert_eq!(r.uint()?, 0x2b);
    for n in [1, -21, 10, 30, 0, i32::MIN, i32::MIN, i32::MIN] {
        assert_eq!(r.int()?, n)
    }
    r.end()?;
    let mut bob = spawn_player(&game, "Bob Two", "b2", 2).await?;
    let start = bob.start_game();
    let mut pos = wire::Reader(&start.0[4..]);
    assert_eq!(
        [pos.float()?, pos.float()?, pos.float()?],
        [-20.5, 5.62, 30.5]
    );
    let mut spawn = wire::Reader(&start.0[40..]);
    assert_eq!([spawn.int()?, spawn.int()?, spawn.int()?], [-21, 10, 30]);
    bob.tick();
    alice.tick();
    assert_eq!(
        game.targeted(None, "spawnpoint", "Al ~1 ~-6 ~-32"),
        "Set spawn for Alice to -20, 4, -2"
    );
    assert!(bob.tick().is_empty());
    let expected = [0x2b, 0, 39, 8, 3, 0, 39, 8, 3];
    assert_eq!(alice.tick()[0].0, expected);
    assert!(alice.tick().is_empty());
    drop(alice);
    let mut again = spawn_player(&game, "Alice", "a1", 3).await?;
    assert_eq!(again.tick()[0].0, expected);
    let start = again.start_game();
    let mut pos = wire::Reader(&start.0[4..]);
    assert_eq!([pos.float()?, pos.float()?, pos.float()?], [0.5, 5.62, 0.5]);
    drop(again);
    drop(bob);
    fs::remove_dir_all(&profiles.0)?;
    Ok(())
}

fn assert_death_fields(mut r: wire::Reader<'_>, expected: Option<[i32; 3]>) -> Result<()> {
    assert_eq!(r.uint()?, 127);
    assert_eq!(r.take(2)?, [6, 6]);
    assert_eq!([r.int()?, r.int()?, r.int()?], expected.unwrap_or_default());
    assert_eq!(r.uint()?, 128);
    assert_eq!(r.take(2)?, [2, 2]);
    assert_eq!(r.int()?, 0);
    assert_eq!(r.uint()?, 129);
    assert_eq!(r.take(2)?, [0, 0]);
    assert_eq!(r.flag()?, expected.is_some());
    assert_eq!(r.take(3)?, [0; 3]);
    r.end()
}

fn assert_death_marker(packets: &[Packet], actor: u32, expected: Option<[i32; 3]>) -> Result<()> {
    let mut count = 0;
    for p in packets.iter().filter(|p| p.0[0] == 0x27) {
        let mut r = wire::Reader(&p.0[1..]);
        if r.uint()? != actor {
            continue;
        }
        assert_eq!(r.take(4)?, [4, 0, 7, 7]);
        r.ulong()?;
        assert_death_fields(r, expected)?;
        count += 1;
    }
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn last_death_follows_the_world_and_survives_logout_on_death_screen() -> Result<()> {
    let profiles = TempKey::new();
    let open = |world: &str| -> Result<_> {
        let mut game = crate::bedrock::Game::new(
            &Settings::parse(&format!("xbox-auth=off\nlevel-name={world}")).unwrap(),
        )?;
        game.open_profiles(&profiles.0, Default::default())?;
        Ok(game)
    };
    let first = Some([-3, 7, 2]);
    {
        let game = open("flat")?;
        let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
        let mut bob = spawn_player(&game, "Bob", "b2", 2).await?;
        alice.tick();
        bob.tick();
        game.targeted(None, "tp", "Alice -2.25 7.5 2.5");
        assert_eq!(game.targeted(None, "kill", "Alice"), "Killed Alice");
        assert_death_marker(&alice.tick(), 1, first)?;
        assert_death_marker(&bob.tick(), 1, first)?;
        assert!(!bob.tick().iter().any(|p| p.0[0] == 0x27));
        alice.receive(&respawn_action(1)?).await?;
        assert_death_marker(&alice.tick(), 1, first)?;
        assert_death_marker(&bob.tick(), 1, first)?;
        let mut late = spawn_player(&game, "Late", "c3", 3).await?;
        // Peers sends at most two skin additions per tick, including the viewer.
        // Alice can be third in the player map regardless of join order.
        let mut visible = late.tick();
        visible.extend(late.tick());
        assert_death_marker(&visible, 1, first)?;
        game.targeted(None, "tp", "Alice 5.75 8.5 -3.25");
        assert_eq!(game.targeted(None, "kill", "Alice"), "Killed Alice");
        assert_death_marker(&alice.tick(), 1, Some([5, 8, -4]))?;
        // Disconnect while dead, before the respawn action.
    }
    {
        let game = open("other")?;
        let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
        assert_death_marker(&alice.initial(), 1, None)?;
    }
    {
        let game = open("flat")?;
        let mut alice = join(&game, "Alice", "a1").await?;
        assert_death_marker(&alice.initial(), 1, Some([5, 8, -4]))?;
        let mut bob = join(&game, "Bob", "b2").await?;
        assert_death_marker(&bob.initial(), 2, None)?;
    }
    fs::remove_dir_all(&profiles.0)?;
    Ok(())
}

fn respawn_action(actor: u32) -> Result<Vec<u8>> {
    let mut p = Packet::new(0x24);
    p.uint(actor);
    p.int(7);
    p.raw(&[0; 7]);
    wire::encode(&[p])
}

#[tokio::test]
async fn death_drops_once_then_respawns_at_personal_safe_spawn() -> Result<()> {
    let game =
        crate::bedrock::Game::new(&Settings::parse("xbox-auth=off\ngamemode=survival").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    assert!(game
        .targeted(Some("Bob"), "kill", "Alice")
        .contains("permission"));
    assert!(game
        .targeted(None, "give", "Alice dirt 65")
        .contains("Gave 65"));
    assert!(game
        .targeted(None, "spawnpoint", "Alice 8 20 3")
        .contains("Set spawn"));
    assert_eq!(game.targeted(Some("Alice"), "suicide", ""), "Killed Alice");
    assert_eq!(game.targeted(None, "kill", "Alice"), "Player already dead");
    let packets = a.tick();
    assert_eq!(packets.iter().filter(|p| p.0[0] == 0xf).count(), 2);
    let info = packets
        .iter()
        .find(|p| p.0.starts_with(&[0xbd, 1]))
        .unwrap();
    let mut msg = wire::Reader(&info.0[2..]);
    assert_eq!(msg.string()?, "death.attack.generic");
    assert_eq!(msg.uint()?, 1);
    assert_eq!(msg.string()?, "Alice");
    msg.end()?;
    assert!(packets
        .iter()
        .any(|p| p.0[0] == 0x2d && p.0.ends_with(&[0, 1])));
    assert!(b.tick().iter().any(|p| p.0 == [0x1b, 1, 3, 0, 0]));
    assert!(a.tick().iter().all(|p| p.0[0] != 0x2d));
    for _ in 0..15 {
        game.tick_entities();
    }
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 0"));
    assert!(game
        .targeted(None, "clear", "Bob dirt 0")
        .contains("Found 65"));
    let mut ready = Packet::new(0x2d);
    ready.raw(&[0; 12]);
    ready.raw(&[2, 1]);
    let response = a.receive(&wire::encode(&[ready])?).await?;
    assert_eq!(response.len(), 1);
    assert_eq!(response[0].0[0], 0x2d);
    assert!(response[0].0.ends_with(&[1, 1]));
    assert!(a.receive(&respawn_action(2)?).await.is_err());
    a.receive(&respawn_action(1)?).await?;
    let packets = a.tick();
    assert!(packets.iter().any(|p| p.0 == [0x1b, 1, 18, 0, 0]));
    assert!(b.tick().iter().any(|p| p.0 == [0x1b, 1, 18, 0, 0]));
    let movement = packets.iter().find(|p| p.0[0] == 0x13).unwrap();
    let mut pose = wire::Reader(&movement.0[2..]);
    assert_eq!(
        [pose.float()?, pose.float()?, pose.float()?],
        [8.5, 5.62, 3.5]
    );
    Ok(())
}

#[tokio::test]
async fn death_creative_clears_without_drops_and_rejoin_respawns() -> Result<()> {
    let settings = Settings::parse("xbox-auth=off\ngamemode=creative").unwrap();
    let dir = TempKey::new();
    let mut game = crate::bedrock::Game::new(&settings)?;
    game.open_profiles(&dir.0, Default::default())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    assert!(game
        .targeted(None, "give", "Alice dirt 2")
        .contains("Gave 2"));
    game.targeted(None, "spawnpoint", "Alice 13 8 -5");
    assert_eq!(game.targeted(None, "kill", "Alice"), "Killed Alice");
    assert!(a.tick().iter().all(|p| p.0[0] != 0x0f));
    drop(a);
    let mut a = spawn_player(&game, "Alice", "a1", 2).await?;
    let start = a.start_game();
    let mut pose = wire::Reader(&start.0[4..]);
    assert_eq!(
        [pose.float()?, pose.float()?, pose.float()?],
        [13.5, 5.62, -4.5]
    );
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 0"));
    assert!(a.tick().iter().all(|p| p.0[0] != 0x2d));
    drop(a);
    fs::remove_dir_all(&dir.0)?;
    Ok(())
}

#[tokio::test]
async fn mending_spends_orb_points_before_level_up_and_syncs_the_tool() -> Result<()> {
    fn shovel_tag(packets: &[Packet]) -> Result<&[u8]> {
        let main = packets
            .iter()
            .find(|p| p.0.starts_with(&[0x31, 0, 36]))
            .unwrap();
        let mut r = wire::Reader(&main.0[3..]);
        r.take(4)?;
        r.uint()?;
        assert!(r.flag()?);
        r.int()?;
        r.uint()?;
        r.bytes()
    }
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    game.targeted(None, "give", "Bob iron_shovel");
    game.targeted(None, "enchant", "Bob mending");
    let fresh = shovel_tag(&b.tick())?.to_vec();
    let pos = [3, 3, 0];
    b.receive(&block_action(2, 0, pos)?).await?;
    for _ in 0..3 {
        game.tick_entities();
    }
    b.receive(&block_action(2, 26, pos)?).await?;
    game.targeted(None, "xp", "50 Bob");
    game.targeted(None, "xp", "1L Alice");
    let worn = b.tick();
    assert_ne!(shovel_tag(&worn)?, fresh);
    assert!(level_data(&worn, 1051)?.is_empty());
    assert!(!worn.iter().any(|p| p.0[0] == 0x7b && p.0[1] == 7));
    a.tick();
    game.targeted(None, "kill", "Alice");
    for _ in 0..170 {
        game.tick_entities();
    }
    let picked = b.tick();
    assert_eq!(shovel_tag(&picked)?, fresh);
    // 50 points plus 6 after one point of repair crosses level 5.
    for packets in [picked, a.tick()] {
        assert!(level_data(&packets, 1051)?.is_empty());
        let mut sounds = packets.iter().filter(|p| p.0[0] == 0x7b);
        assert_sound(
            sounds.next().unwrap(),
            "levelup",
            [0.5, 4., 0.5],
            0x1000_0000,
        )?;
        assert!(sounds.next().is_none());
    }
    Ok(())
}

#[tokio::test]
async fn xp_command_persistence_death_orbs_and_pickup() -> Result<()> {
    use crate::bedrock::Game;
    fn level(packets: &[Packet]) -> Option<f32> {
        let key = b"minecraft:player.level";
        let p = &packets.iter().find(|p| p.0[0] == 0x1d)?.0;
        let i = p.windows(key.len()).position(|w| w == key)?;
        Some(f32::from_le_bytes(p[i - 17..i - 13].try_into().ok()?))
    }
    let settings = Settings::parse("xbox-auth=off").unwrap();
    let profiles = TempKey::new();
    let mut game = Game::new(&settings)?;
    game.open_profiles(&profiles.0, Default::default())?;
    {
        let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
        assert!(game
            .targeted(Some("Alice"), "xp", "1L")
            .contains("permission"));
        assert!(game.targeted(None, "xp", "-1 Alice").contains("Cannot"));
        assert!(game.targeted(None, "xp", "7 Ali").contains("+7 XP points"));
        assert_eq!(level(&alice.tick()), Some(1.));
        assert!(game
            .targeted(None, "xp", "2L Alice")
            .contains("+2 XP levels"));
        assert_eq!(level(&alice.tick()), Some(3.));
        game.targeted(None, "xp", "-2L Alice");
    }
    {
        let mut alice = spawn_player(&game, "Alice", "a1", 2).await?;
        assert_eq!(level(&alice.initial()), Some(1.));
        let mut bob = spawn_player(&game, "Bob", "b2", 3).await?;
        game.targeted(None, "kill", "Alice");
        assert_eq!(level(&alice.tick()), Some(0.));
        let packets = bob.tick();
        let orb = packets.iter().find(|p| p.0[0] == 0x0d).unwrap();
        let mut r = wire::Reader(&orb.0[1..]);
        let actor = r.int()?;
        assert_eq!(r.uint()?, actor as u32);
        assert_eq!(r.string()?, "minecraft:xp_orb");
        r.take(40)?;
        assert_eq!(r.take(5)?, [0, 1, 15, 2, 2]);
        assert_eq!(r.int()?, 7);
        assert_eq!(r.take(4)?, [0; 4]);
        r.end()?;
        for _ in 0..20 {
            game.tick_entities();
        }
        assert_eq!(level(&bob.tick()), None);
        for _ in 0..150 {
            game.tick_entities();
        }
        let picked = bob.tick();
        assert_eq!(level(&picked), Some(1.));
        assert_eq!(level_data(&picked, 1051)?, [0]);
        assert!(picked.iter().any(|p| p.0 == [0x0e, 2 * actor as u8]));
        assert_eq!(level(&alice.tick()), None);
    }
    fs::remove_dir_all(&profiles.0)?;
    Ok(())
}

#[tokio::test]
async fn particles_respect_known_chunks_and_command_limits() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    assert!(game
        .targeted(Some("Bob"), "particle", "heart ~ ~ ~ 0 0 0")
        .contains("permission"));
    assert!(game
        .targeted(None, "particle", "heart 0 5 0 0 0 0 513")
        .contains("limit"));
    assert!(game
        .targeted(None, "particle", "heart 0 5 0 NaN 0 0 1")
        .contains("Usage"));
    game.targeted(None, "particle", "smoke 512 5 512 0 0 0");
    assert!(game
        .targeted(None, "particle", "heart 0.5 5 0.5 0 0 0 3 2")
        .contains("Spawned 3"));
    for s in [&mut a, &mut b] {
        let packets = s.tick();
        let effects = packets
            .iter()
            .filter(|p| p.0[0] == 0x19)
            .collect::<Vec<_>>();
        assert_eq!(effects.len(), 3);
        let mut r = wire::Reader(&effects[0].0[1..]);
        assert_eq!(r.int()?, 0x4000 | 20);
        assert_eq!([r.float()?, r.float()?, r.float()?], [0.5, 5., 0.5]);
        assert_eq!(r.int()?, 2);
        r.end()?;
        assert!(s.tick().iter().all(|p| p.0[0] != 0x19));
    }
    Ok(())
}

fn current_attribute(packets: &[Packet], name: &str) -> Option<f32> {
    let key = format!("minecraft:{name}");
    let p = &packets.iter().find(|p| p.0[0] == 0x1d)?.0;
    let i = p.windows(key.len()).position(|w| w == key.as_bytes())?;
    Some(f32::from_le_bytes(p[i - 17..i - 13].try_into().ok()?))
}

#[tokio::test]
async fn effects_persist_sync_expire_and_respect_visibility() -> Result<()> {
    let mut game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let dir = TempKey::new();
    game.open_profiles(&dir.0, Default::default())?;
    {
        let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
        let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
        a.tick();
        b.tick();
        assert!(game
            .targeted(Some("Alice"), "effect", "@s speed")
            .contains("permission"));
        for args in [
            "Alice speed -1",
            "Alice speed 3 256",
            "Alice speed 107374183",
            "Alice invalid",
        ] {
            assert!(!game.targeted(None, "effect", args).contains("Applied"));
        }
        game.targeted(None, "effect", "Alice speed 1 1 true");
        let add = a.tick();
        assert!(add.iter().any(|p| p.0 == [0x1c, 1, 1, 2, 2, 0, 40, 0, 0]));
        assert!((current_attribute(&add, "movement").unwrap() - 0.14).abs() < 1e-5);
        assert!(game
            .targeted(None, "effect", "Alice speed 4")
            .contains("stronger"));
        game.targeted(None, "effect", "Alice speed 1 2");
        assert!(a
            .tick()
            .iter()
            .any(|p| p.0 == [0x1c, 1, 2, 2, 4, 1, 40, 0, 0]));
        for _ in 0..19 {
            game.tick_entities();
        }
        assert!(a.tick().iter().all(|p| p.0[0] != 0x1c));
        game.tick_entities();
        assert!(a
            .tick()
            .iter()
            .any(|p| p.0 == [0x1c, 1, 3, 2, 0, 0, 0, 0, 0]));
        game.targeted(None, "effect", "Alice invisibility infinite");
        assert!(b.tick().iter().any(|p| p.0[0] == 0x27));
        game.targeted(None, "effect", "Alice instant_damage");
        game.tick_entities();
        assert_eq!(current_attribute(&a.tick(), "health"), Some(14.));
        assert!(b.tick().iter().any(|p| p.0 == [0x1b, 1, 2, 0, 0]));
    }
    {
        let mut a = spawn_player(&game, "Alice", "a1", 3).await?;
        let initial = a.initial();
        assert_eq!(current_attribute(&initial, "health"), Some(14.));
        assert!(initial
            .iter()
            .any(|p| p.0 == [0x1c, 3, 1, 28, 0, 1, 1, 0, 0]));
        game.targeted(None, "effect", "Alice clear");
        game.targeted(None, "effect", "Alice instant_health");
        game.tick_entities();
        let output = a.tick();
        assert!(output.iter().any(|p| p.0[0] == 0x1c && p.0[2] == 3));
        assert_eq!(current_attribute(&output, "health"), Some(18.));
        game.targeted(None, "effect", "Alice instant_damage 1 2");
        for _ in 0..10 {
            game.tick_entities();
        }
        assert!(a.tick().iter().any(|p| p.0[0] == 0x2d));
    }
    fs::remove_dir_all(&dir.0)?;
    Ok(())
}

#[tokio::test]
async fn hunger_absorption_resistance_and_regeneration() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    game.targeted(None, "effect", "Alice absorption");
    game.targeted(None, "effect", "Alice instant_damage");
    game.tick_entities();
    let state = a.tick();
    assert_eq!(current_attribute(&state, "health"), Some(18.));
    assert_eq!(current_attribute(&state, "absorption"), Some(0.));
    for _ in 0..79 {
        game.tick_entities();
    }
    let state = a.tick();
    assert_eq!(current_attribute(&state, "health"), Some(19.));
    assert_eq!(current_attribute(&state, "player.saturation"), Some(19.));
    game.targeted(None, "effect", "Alice resistance 2 4");
    game.targeted(None, "effect", "Alice instant_damage");
    game.targeted(None, "effect", "Alice hunger 1 255");
    for _ in 0..4 {
        game.tick_entities();
    }
    let state = a.tick();
    assert_eq!(current_attribute(&state, "health"), Some(19.));
    assert!(current_attribute(&state, "player.hunger").unwrap() < 20.);
    game.targeted(None, "effect", "Alice clear");
    game.targeted(None, "effect", "Alice saturation 1 255");
    game.targeted(None, "effect", "Alice regeneration");
    game.tick_entities();
    let state = a.tick();
    assert_eq!(current_attribute(&state, "health"), Some(20.));
    assert_eq!(current_attribute(&state, "player.hunger"), Some(20.));
    Ok(())
}

fn entity_flags(packets: &[Packet], actor: u32) -> Result<Option<u64>> {
    for packet in packets.iter().filter(|p| p.0[0] == 0x27) {
        let mut r = wire::Reader(&packet.0[1..]);
        if r.uint()? == actor {
            assert!(matches!(r.uint()?, 1 | 4));
            assert_eq!(r.take(3)?, [0, 7, 7]);
            return Ok(Some(r.ulong()? >> 1));
        }
    }
    Ok(None)
}

#[tokio::test]
async fn fire_aspect_attack_resistance_and_rejoin_sync() -> Result<()> {
    let mut game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let dir = TempKey::new();
    game.open_profiles(&dir.0, Default::default())?;
    {
        let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
        let mut bob = spawn_player(&game, "Bob", "b2", 2).await?;
        for (cmd, args) in [
            ("tp", "Bob 0.5 4 3.5"),
            ("give", "Alice wooden_sword"),
            ("enchant", "Alice fire_aspect"),
            ("enchant", "Alice sharpness"),
            ("effect", "Bob invisibility infinite"),
            ("effect", "Bob fire_resistance 1"),
        ] {
            game.targeted(None, cmd, args);
        }
        alice.tick();
        bob.tick();
        let mut hit = Packet::new(0x1e);
        hit.raw(&[0, 0, 3, 0, 2, 2, 0, 0]);
        hit.raw(&310i16.to_le_bytes());
        hit.raw(&[0; 30]);
        let hit = wire::encode(&[hit])?;
        alice.receive(&hit).await?;
        let reply = bob.tick();
        assert_eq!(current_attribute(&reply, "health"), Some(14.));
        for packets in [reply, alice.tick()] {
            let flags = entity_flags(&packets, 2)?.unwrap();
            assert_eq!(flags & 33, 33); // invisible and on fire
            assert_eq!(flags & (1 << 14), 0);
            let sound = packets.iter().find(|p| p.0[0] == 0x7b).unwrap();
            let mut r = wire::Reader(&sound.0[1..]);
            assert_eq!(r.string()?, "attack.strong");
            r.take(12)?;
            assert_eq!(r.int()?, -1);
            assert_eq!(r.string()?, "minecraft:player");
            assert!(packets
                .iter()
                .any(|p| p.0 == [0x2c, 5, 2, 0, 0, 112, 65, 0, 0]));
        }
        for _ in 0..5 {
            game.tick_entities();
        }
        alice.receive(&hit).await?;
        let cooldown = bob.tick();
        assert_eq!(current_attribute(&cooldown, "health"), None);
        assert!(cooldown
            .iter()
            .any(|p| p.0.starts_with(b"\x7b\x0fattack.nodamage")));
        for _ in 0..15 {
            game.tick_entities();
        }
        assert_eq!(current_attribute(&bob.tick(), "health"), None);
        for _ in 0..20 {
            game.tick_entities();
        }
        assert_eq!(current_attribute(&bob.tick(), "health"), Some(13.));
        drop(bob);
        let mut bob = spawn_player(&game, "Bob", "b2", 3).await?;
        assert_eq!(entity_flags(&bob.initial(), 3)?.unwrap() & 33, 33);
        for _ in 0..39 {
            game.tick_entities();
        }
        assert_eq!(current_attribute(&bob.tick(), "health"), Some(12.));
        game.tick_entities();
        let ending = bob.tick();
        assert_eq!(entity_flags(&ending, 3)?.unwrap() & 33, 32);
        // Natural hunger regeneration and the last burn both run on tick 80.
        assert_eq!(current_attribute(&ending, "health"), Some(12.));
    }
    fs::remove_dir_all(&dir.0)?;
    Ok(())
}

#[tokio::test]
async fn melee_respects_pvp_range_cooldown_and_hand() -> Result<()> {
    for pvp in ["off", "on"] {
        let game = crate::bedrock::Game::new(
            &Settings::parse(&format!("xbox-auth=off\npvp={pvp}")).unwrap(),
        )?;
        let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
        let mut bob = spawn_player(&game, "Bob", "b2", 2).await?;
        game.targeted(None, "tp", "Bob 0.5 4 3.5");
        alice.tick();
        bob.tick();
        let hit = |actor, slot| {
            let mut p = Packet::new(0x1e);
            p.raw(&[0, 0, 3, 0]); // no request, UseItemOnEntity, no predicted changes
            p.uint(actor);
            p.int(1);
            p.int(slot);
            p.raw(&[0; 33]); // main hand, empty wrapper, positions
            wire::encode(&[p])
        };
        alice.receive(&hit(2, 1)?).await?;
        alice.receive(&hit(1, 0)?).await?;
        assert!(bob.tick().is_empty());
        alice.receive(&hit(2, 0)?).await?;
        let reply = bob.tick();
        if pvp == "off" {
            assert!(reply.is_empty());
            continue;
        }
        assert_eq!(current_attribute(&reply, "health"), Some(19.));
        assert!(reply.iter().any(|p| p.0[0] == 0x28));
        assert!(reply.iter().any(|p| p.0.starts_with(&[0x2c, 1, 1])));
        alice.receive(&hit(2, 0)?).await?;
        assert_eq!(current_attribute(&bob.tick(), "health"), None);
        for _ in 0..10 {
            game.tick_entities();
        }
        alice.receive(&hit(2, 0)?).await?;
        assert_eq!(current_attribute(&bob.tick(), "health"), Some(18.));
        game.targeted(None, "tp", "Bob 0.5 4 10");
        for _ in 0..10 {
            game.tick_entities();
        }
        alice.receive(&hit(2, 0)?).await?;
        assert_eq!(current_attribute(&bob.tick(), "health"), None);
        game.targeted(None, "gamemode", "creative Bob");
        game.targeted(None, "tp", "Bob 0.5 4 3");
        alice.receive(&hit(2, 0)?).await?;
        assert_eq!(current_attribute(&bob.tick(), "health"), None);
        game.targeted(None, "gamemode", "survival Bob");
        assert!(game
            .targeted(None, "effect", "Alice strength 10 80")
            .contains("Applied"));
        alice.receive(&hit(2, 0)?).await?;
        let mut expected = Packet::new(0xbd);
        expected.string("death.attack.player");
        expected.uint(2);
        expected.string("Bob");
        expected.string("Alice");
        let mut broadcast = Packet::new(9);
        broadcast.raw(&[1, 2, 2]);
        broadcast.raw(&expected.0[2..]);
        broadcast.raw(&[0; 4]);
        let attacker = alice.tick();
        assert!(attacker.iter().any(|p| p.0 == broadcast.0));
        assert!(!attacker.iter().any(|p| p.0.starts_with(&[0xbd, 1])));
        drop(alice);
        let victim = bob.tick();
        assert!(victim.iter().any(|p| p.0 == expected.0));
        assert!(victim.iter().any(|p| p.0 == broadcast.0));
    }
    Ok(())
}

#[tokio::test]
async fn fall_damage_uses_landing_and_jump_boost() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
    let movement = |y| {
        let mut p = Packet::new(0x90);
        for value in [0.0, 0.0, 0.5, y, 0.5, 0.0, 0.0, 0.0] {
            p.float(value);
        }
        p.raw(&[0; 58]);
        wire::encode(&[p])
    };
    for (effect, expected) in [(false, 17.), (true, 16.)] {
        if effect {
            game.targeted(None, "effect", "Alice jump_boost 10 1");
        }
        alice.receive(&movement(11.62)?).await?;
        alice.receive(&movement(7.62)?).await?;
        assert_eq!(current_attribute(&alice.tick(), "health"), None);
        alice.receive(&movement(5.62)?).await?;
        assert_eq!(current_attribute(&alice.tick(), "health"), Some(expected));
        for _ in 0..10 {
            game.tick_entities();
        }
    }
    Ok(())
}

#[tokio::test]
async fn use_helmet_equips_and_broadcasts_to_nearby_player() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut player = spawn_player(&game, "Builder", "a1", 1).await?;
    let mut viewer = spawn_player(&game, "Viewer", "a2", 2).await?;
    viewer.tick();
    player.tick();
    assert!(game
        .targeted(None, "give", "Builder diamond_helmet")
        .contains("Gave 1"));
    let updates = player.tick();
    let equipment = &updates.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let mut use_air = place_block(&equipment[2..equipment.len() - 3], 0);
    use_air.0[5] = 2; // signed VarInt ACTION_CLICK_AIR
    player.receive(&wire::encode(&[use_air])?).await?;
    let updates = player.tick();
    let armor = updates
        .iter()
        .find(|p| p.0.starts_with(&[0x31, 120, 4]))
        .unwrap();
    assert_eq!(&armor.0[3..5], &350i16.to_le_bytes());
    let observed = viewer.tick();
    for packets in [&updates, &observed] {
        let mut sounds = packets.iter().filter(|p| p.0[0] == 0x7b);
        assert_sound(
            sounds.next().unwrap(),
            "armor.equip_diamond",
            [0.5, 4., 0.5],
            -1,
        )?;
        assert!(sounds.next().is_none());
    }
    let visible = observed.iter().find(|p| p.0[0] == 0x20).unwrap();
    assert_eq!(&visible.0[2..4], &350i16.to_le_bytes());
    assert!(viewer.tick().iter().all(|p| p.0[0] != 0x20));
    Ok(())
}

#[tokio::test]
async fn food_start_and_finish_sync_metadata_and_effects() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut player = spawn_player(&game, "Eater", "a1", 1).await?;
    let mut viewer = spawn_player(&game, "Watcher", "b2", 2).await?;
    player.tick();
    viewer.tick();
    assert!(game
        .targeted(None, "give", "Eater golden_apple 1")
        .contains("Gave 1"));
    let updates = player.tick();
    let equipment = &updates.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let mut use_air = place_block(&equipment[2..equipment.len() - 3], 0);
    use_air.0[5] = 2;
    let frame = wire::encode(&[use_air])?;
    player.receive(&frame).await?;
    let started = player.tick();
    let flags = &started.iter().find(|p| p.0[0] == 0x27).unwrap().0;
    assert_ne!(flags[6] & 0x20, 0);
    for _ in 0..32 {
        game.tick_entities();
    }
    player.receive(&frame).await?;
    let finished = player.tick();
    let observed = viewer.tick();
    for packets in [&observed, &finished] {
        let bites = packets
            .iter()
            .filter(|p| p.0.starts_with(&[0x1b, 1, 57]))
            .collect::<Vec<_>>();
        assert_eq!(bites.len(), 8);
        let mut r = wire::Reader(&bites[0].0[3..]);
        let item_id = i16::from_le_bytes(equipment[2..4].try_into()?);
        assert_eq!(r.int()?, i32::from(item_id) << 16);
        assert!(!r.flag()?);
        r.end()?;
        let mut sounds = packets.iter().filter(|p| p.0[0] == 0x7b);
        assert_sound(sounds.next().unwrap(), "burp", [0.5, 4., 0.5], -1)?;
        assert!(sounds.next().is_none());
    }
    let flags = &finished.iter().find(|p| p.0[0] == 0x27).unwrap().0;
    assert_eq!(flags[6] & 0x20, 0);
    assert_eq!(finished.iter().filter(|p| p.0[0] == 0x1c).count(), 2);
    assert!(finished
        .iter()
        .any(|p| p.0.starts_with(&[0x31, 0, 36, 0, 0, 0, 0])));
    Ok(())
}

#[tokio::test]
async fn workbench_open_and_close_packets() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut player = spawn_player(&game, "Builder", "a1", 1).await?;
    player.tick();
    game.targeted(None, "give", "Builder crafting_table 1");
    let updates = player.tick();
    let equipment = &updates.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let placement = wire::encode(&[place_block(&equipment[2..equipment.len() - 3], 3)])?;
    let response = player.receive(&placement).await?;
    let mut click = place_block(&response[0].0[5..], 3);
    click.0[8] = 8; // y = 4, where the table was just placed
    let open = player.receive(&wire::encode(&[click])?).await?;
    assert_eq!(open[0].0, [0x2e, 2, 1, 6, 8, 0, 1]);
    let main = wire::encode(&[Packet(vec![0x21, 6, 1, 0])])?;
    let wait = player.receive(&main).await?;
    assert_eq!(wait.len(), 1);
    assert_eq!(wait[0].0, [0x2f, 2, 1, 1]);
    let mut close = Packet::new(0x2f);
    close.raw(&[2, 1, 0]);
    let ack = player.receive(&wire::encode(&[close])?).await?;
    assert_eq!(ack[0].0, [0x2f, 2, 1, 0]);
    assert_eq!(ack[1].0, [0x2e, 3, 255, 0, 0, 0, 2]);
    Ok(())
}

#[tokio::test]
async fn personal_inventory_checks_owner_and_window_ids() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let _a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    let packet = |bytes: &[u8]| wire::encode(&[Packet(bytes.to_vec())]);
    for ignored in [[0x21, 4, 2, 0], [0x21, 6, 1, 0]] {
        assert!(b.receive(&packet(&ignored)?).await?.is_empty());
    }
    assert!(b.receive(&packet(&[0x21, 6, 2, 1, 0])?).await.is_err());
    let mut with_position = vec![0x21, 6, 2, 1];
    with_position.extend([0; 12]);
    let request = packet(&with_position)?;
    let first = b.receive(&request).await?;
    assert_eq!(first[0].0, [0x2e, 2, 255, 0, 0, 0, 4]);
    assert!(b.receive(&request).await?.is_empty());
    let rejected = b.receive(&packet(&[0x2f, 255, 255, 0])?).await?;
    assert_eq!(rejected[0].0, [0x2f, 2, 255, 0]);
    assert_eq!(b.receive(&request).await?[0].0[1], 3);
    b.receive(&packet(&[0x2f, 2, 255, 0])?).await?;
    assert!(b.receive(&request).await?.is_empty());
    b.receive(&packet(&[0x2f, 3, 255, 0])?).await?;
    assert_eq!(b.receive(&request).await?[0].0[1], 4);
    Ok(())
}

#[tokio::test]
async fn authenticated_rejoin_releases_a_stalled_session() -> Result<()> {
    use crate::bedrock::{
        connection::{serve, Delivery, JoinTrace, Transport},
        Game, Session,
    };
    // Simulate a vanished peer after Login. The server has no close signal.
    struct Stalled {
        incoming: std::collections::VecDeque<Vec<u8>>,
        admitted: Arc<tokio::sync::Notify>,
    }
    impl Transport for Stalled {
        async fn recv(&mut self) -> Result<Vec<u8>> {
            if let Some(frame) = self.incoming.pop_front() {
                return Ok(frame);
            }
            self.admitted.notify_one();
            std::future::pending().await
        }
        async fn transmit(&mut self, _: &[u8], _: Delivery) -> Result<()> {
            Ok(())
        }
    }
    let settings = Settings::parse("max-players=1\nxbox-auth=on").unwrap();
    let game = Game::new(&settings)?;
    let ip = "127.0.0.1".parse()?;
    let path = TempKey::new();
    let first = Identity::load(&path.0, "first".into())?;
    let fp = format!("sha-256 {}", ["aa"; 32].join(":"));
    let binding = identity::verify(&first.issue(&fp)?, &fp)?;
    let mut request = vec![6, 0xc1, 1];
    request.extend(crate::network::PROTOCOL.to_be_bytes());
    let login = wire::encode(&[first.test_online_login(&game).await?])?;
    let admitted = Arc::new(tokio::sync::Notify::new());
    let mut old = Stalled {
        incoming: [request, login].into(),
        admitted: admitted.clone(),
    };
    let old_session = serve(
        Session::new(&game, ip, Some(binding)),
        1,
        &mut old,
        JoinTrace::default(),
    );
    let rejoin = async {
        admitted.notified().await;
        let path = TempKey::new();
        let second = Identity::load(&path.0, "second".into())?;
        let binding = identity::verify(&second.issue(&fp)?, &fp)?;
        let login = wire::encode(&[second.test_online_login(&game).await?])?;
        let mut invalid = Session::new(&game, ip, Some([0; 32]));
        assert!(invalid.receive(&login).await.is_err());
        let mut new = Session::new(&game, ip, Some(binding));
        assert_eq!(new.receive(&login).await?.len(), 2);
        assert_eq!(new.start_game().0[2], 2);
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(old_session, rejoin)
    })
    .await??;
    Ok(())
}

// Check raw SDP, before the advertised public address hides unintended
// candidates. Allow both loopback families so a dual-stack CI host exposes
// the same reader race as a wildcard listener on a VPS with IPv6 enabled.
#[tokio::test]
async fn mux_gathers_only_the_bound_socket_family() -> Result<()> {
    for (bind, expected) in [("127.0.0.1:0", [1, 0]), ("[::1]:0", [0, 1])] {
        let socket = match UdpSocket::bind(bind).await {
            Ok(socket) => socket,
            Err(_) if bind.starts_with('[') => continue, // IPv4-only host
            Err(e) => return Err(e.into()),
        };
        let mux = mux::Mux::new(socket);
        let mut se = SettingEngine::default();
        se.set_include_loopback_candidate(true);
        se.set_ip_filter(Box::new(|addr| addr.is_loopback()));
        mux.configure_ice(&mut se)?;
        let api = APIBuilder::new().with_setting_engine(se).build();
        let pc = api.new_peer_connection(Default::default()).await?;
        pc.create_data_channel(channel::RELIABLE, None).await?;
        let offer = pc.create_offer(None).await?;
        let mut done = pc.gathering_complete_promise().await;
        pc.set_local_description(offer).await?;
        timeout(Duration::from_secs(5), done.recv()).await?;
        let local = pc.local_description().await.context("missing local SDP")?;
        pc.close().await?;
        mux.close().await?;
        assert_eq!(sdp::local_hosts(&local.sdp), expected, "{bind}");
    }
    Ok(())
}

fn movement_input(flags: &[i32], x: f32) -> Result<Vec<u8>> {
    let mut p = Packet::new(0x90);
    for f in [0., 0., x, 5.62, 0.5, 0., 0., 0.] {
        p.float(f);
    }
    p.uint(flags.len() as u32);
    for &flag in flags {
        p.int(flag);
    }
    p.raw(&[0; 57]);
    wire::encode(&[p])
}

#[tokio::test]
async fn movement_transitions_sync_speed_hunger_and_swing() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    for x in [1.5, 3.5] {
        a.receive(&movement_input(&[25, 31, 39], x)?).await?;
    }
    game.tick_entities();
    let own = a.tick();
    let peer = b.tick();
    assert!((current_attribute(&own, "movement").unwrap() - 0.13).abs() < 1e-5);
    assert!((current_attribute(&own, "player.exhaustion").unwrap() - 0.23).abs() < 1e-5);
    for packets in [&own, &peer] {
        assert_eq!(entity_flags(packets, 1)?.unwrap() & 10, 8);
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.0[0] == 0x7b && p.0[2..].starts_with(b"attack.nodamage"))
                .count(),
            1
        );
    }
    assert_eq!(peer.iter().filter(|p| p.0[0] == 0x2c).count(), 1);
    game.targeted(None, "effect", "Alice speed infinite");
    a.receive(&movement_input(&[25, 26], 3.5)?).await?;
    assert!((current_attribute(&a.tick(), "movement").unwrap() - 0.156).abs() < 1e-5);
    a.receive(&movement_input(&[26, 27, 8], 3.5)?).await?;
    let stopped = a.tick();
    assert!((current_attribute(&stopped, "movement").unwrap() - 0.12).abs() < 1e-5);
    for packets in [stopped, b.tick()] {
        assert_eq!(entity_flags(&packets, 1)?.unwrap() & 10, 2);
    }
    Ok(())
}

#[tokio::test]
async fn movement_invalid_flags_do_not_mutate_or_charge() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    a.tick();
    for bad in [25, -1, 66] {
        assert!(a
            .receive(&movement_input(&[25, 31, bad], 5.)?)
            .await
            .is_err());
    }
    game.tick_entities();
    assert_eq!(current_attribute(&a.tick(), "player.exhaustion"), None);
    a.receive(&movement_input(&[31], 0.5)?).await?;
    game.tick_entities();
    assert_eq!(
        current_attribute(&a.tick(), "player.exhaustion"),
        Some(0.05)
    );
    a.receive(&movement_input(&[25], 0.5)?).await?;
    game.targeted(None, "tp", "Alice 8 4 0");
    game.tick_entities();
    assert_eq!(
        current_attribute(&a.tick(), "player.exhaustion"),
        Some(0.05)
    );
    Ok(())
}

#[tokio::test]
async fn movement_sneak_places_on_workbench_but_empty_hand_opens() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut player = spawn_player(&game, "Builder", "a1", 1).await?;
    player.tick();
    game.targeted(None, "give", "Builder crafting_table 2");
    let updates = player.tick();
    let equipment = &updates.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let placement = wire::encode(&[place_block(&equipment[2..equipment.len() - 3], 3)])?;
    let mut response = player.receive(&placement).await?;
    player.receive(&movement_input(&[8, 27], 0.5)?).await?;
    for y in [4, 5] {
        let mut click = place_block(&response[0].0[5..], 3);
        click.0[8] = y * 2;
        response = player.receive(&wire::encode(&[click])?).await?;
        if y == 4 {
            assert_eq!(&response[1].0[..4], &[0x15, 6, 10, 0]);
            assert!(!response.iter().any(|p| p.0[0] == 0x2e));
        } else {
            assert_eq!(response[0].0, [0x2e, 2, 1, 6, 10, 0, 1]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn movement_flight_permissions_and_mode_changes() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mask = |packets: Vec<Packet>| {
        let p = packets
            .iter()
            .find(|p| p.0.starts_with(&[0xbb, 1]))
            .unwrap();
        u32::from_le_bytes(p.0[19..23].try_into().unwrap()) >> 9 & 3
    };
    a.tick();
    a.receive(&movement_input(&[42], 0.5)?).await?;
    assert_eq!(mask(a.initial()), 0);
    game.gamemode(None, "c Alice");
    assert_eq!(mask(a.tick()), 2);
    a.receive(&movement_input(&[], 0.5)?).await?;
    a.receive(&movement_input(&[42], 0.5)?).await?;
    assert_eq!(mask(a.tick()), 3);
    let mut invalid = Packet::new(0x3e);
    invalid.int(0);
    assert_eq!(mask(a.receive(&wire::encode(&[invalid])?).await?), 3);
    a.receive(&movement_input(&[43], 0.5)?).await?;
    assert_eq!(mask(a.tick()), 2);
    game.gamemode(None, "v Alice");
    assert_eq!(mask(a.tick()), 1);
    game.gamemode(None, "c Alice");
    assert_eq!(mask(a.tick()), 3);
    game.gamemode(None, "a Alice");
    assert_eq!(mask(a.tick()), 0);
    Ok(())
}

#[tokio::test]
async fn movement_swim_glide_metadata() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    for (flags, expected) in [
        (vec![29], 1u64 << 57),
        (vec![30, 32], 1 << 32),
        (vec![33], 0),
    ] {
        a.receive(&movement_input(&flags, 0.5)?).await?;
        for packets in [a.tick(), b.tick()] {
            assert_eq!(
                entity_flags(&packets, 1)?.unwrap() & ((1 << 57) | (1 << 32)),
                expected
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn emotes_use_sender_identity_visibility_and_six_tick_cooldown() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    let emote = |id: &str| {
        let mut p = Packet::new(0x8a);
        p.uint(2);
        p.string(id);
        p.uint(1000);
        p.string("spoof");
        p.string("untrusted");
        p.raw(&[255]);
        wire::encode(&[p])
    };
    let events = |packets: Vec<Packet>| {
        packets
            .into_iter()
            .filter(|p| p.0.starts_with(&[0x8a, 1]))
            .map(|p| p.0)
            .collect::<Vec<_>>()
    };
    let mut expected = Packet::new(0x8a);
    expected.uint(1);
    expected.string("wave");
    expected.raw(&[0, 0, 0, 3]);
    let wave = emote("wave")?;
    assert!(a.receive(&wave).await?.is_empty());
    assert!(events(a.tick()).is_empty());
    assert_eq!(events(b.tick()), [expected.0.clone()]);
    for _ in 0..5 {
        game.tick_entities();
    }
    a.receive(&emote("other")?).await?;
    assert!(events(b.tick()).is_empty());
    game.tick_entities();
    a.receive(&wave).await?;
    assert_eq!(events(b.tick()), [expected.0]);
    game.gamemode(None, "v Alice");
    for _ in 0..6 {
        game.tick_entities();
    }
    a.receive(&wave).await?;
    assert!(events(b.tick()).is_empty());
    game.gamemode(None, "c Alice");
    assert!(events(b.tick()).is_empty());
    Ok(())
}

#[tokio::test]
async fn pick_block_uses_world_and_server_inventory() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    let pick = |x, y| {
        let mut p = Packet::new(0x22);
        p.int(x);
        p.int(y);
        p.int(0);
        p.raw(&[1, 8]); // client-supplied slot must not decide the destination
        wire::encode(&[p])
    };
    game.targeted(None, "give", "Alice oak_planks 1");
    game.targeted(None, "give", "Alice dirt 8");
    a.tick();
    b.tick();
    assert!(a.receive(&pick(3, 3)?).await?.is_empty());
    let selected = a.receive(&pick(3, 2)?).await?;
    assert_eq!(selected.len(), 1);
    let hand = &selected[0].0;
    assert_eq!(&hand[..2], &[0x1f, 1]);
    assert_eq!(&hand[4..6], &[8, 0]);
    assert_eq!(&hand[hand.len() - 3..], &[1, 1, 0]);
    assert!(b.tick().iter().any(|p| p.0 == *hand));
    game.gamemode(None, "c Alice");
    a.tick();
    assert!(a.receive(&pick(30000, 3)?).await?.is_empty());
    assert!(a.receive(&pick(3, 4)?).await?.is_empty());
    let created = a.receive(&pick(3, 3)?).await?;
    assert_eq!(&created[0].0[..5], &[0x32, 0, 2, 0, 0]);
    let hand = &created[1].0;
    assert_eq!(&hand[hand.len() - 3..], &[2, 2, 0]);
    assert!(a.receive(&pick(3, 3)?).await?.is_empty());
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 8"));
    Ok(())
}

fn skin_change(full_id: &str, width: u32, persona: bool) -> Packet {
    let mut p = Packet::new(0x5d);
    p.raw(&[255; 16]);
    p.string("test-change");
    p.string(r#"{"geometry":{"default":"geometry.humanoid.custom"}}"#);
    p.raw(&width.to_le_bytes());
    p.raw(&32u32.to_le_bytes());
    p.bytes(&[70; 8192]);
    p.uint(0);
    p.raw(&[0; 8]);
    p.bytes(&[]);
    p.string("{}");
    p.string("");
    p.string("");
    p.string("");
    p.string(full_id);
    p.raw(&[1, 0, 0, 0, 0]);
    p.raw(&[0, 0, 1, persona as u8, 0, 1, 1]);
    for _ in 0..4 {
        p.string("do-not-forward");
    }
    p
}

#[tokio::test]
async fn skin_change_updates_listed_players_and_late_joiners() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    let change = wire::encode(&[skin_change("skin-change-1", 64, false)])?;
    a.receive(&change).await?;
    let update = |s: &mut crate::bedrock::Session<'_>| {
        s.tick().into_iter().find(|p| p.0[0] == 0x5d).map(|p| p.0)
    };
    let own = update(&mut a).unwrap();
    assert_eq!(update(&mut b), Some(own.clone()));
    assert_eq!(
        &own[1..17],
        &[
            0x60, 0x43, 0x52, 0x7f, 0x25, 0x46, 0x12, 0x38, 0xa1, 0xa2, 0x07, 0x63, 0x98, 0x2b,
            0x1a, 0xa4
        ]
    );
    assert!(!own.windows(14).any(|s| s == b"do-not-forward"));
    let mut r = wire::Reader(&own[17..]);
    assert_eq!(r.string()?, "test-change");
    r.string()?;
    r.take(8)?;
    assert_eq!(r.bytes()?, &[70; 8192]);
    a.receive(&change).await?;
    assert!(update(&mut a).is_none() && update(&mut b).is_none());
    let mut c = spawn_player(&game, "Carol", "c3", 3).await?;
    // spawn_player skips initial(), so the self entry also occupies one of
    // the two list slots per tick. Map order must not decide this assertion.
    let mut list = c.tick();
    list.extend(c.tick());
    assert_eq!(list.iter().filter(|p| p.0[0] == 0x3f).count(), 3);
    assert_eq!(
        list.iter()
            .filter(|p| p.0[0] == 0x3f && p.0.windows(11).any(|s| s == b"test-change"))
            .count(),
        1
    );
    assert!(a
        .receive(&wire::encode(&[skin_change("bad", 63, false)])?)
        .await
        .is_err());
    assert!(update(&mut b).is_none());
    a.receive(&wire::encode(&[skin_change("persona", 64, true)])?)
        .await?;
    let persona = update(&mut b).unwrap();
    let mut r = wire::Reader(&persona[17..]);
    assert_eq!(r.string()?, "Standard_Custom");
    r.string()?;
    r.take(8)?;
    let image = r.bytes()?;
    assert_eq!(image.len(), 16384);
    assert!(image
        .as_chunks::<4>()
        .0
        .iter()
        .all(|c| c[3] == 255 && c == &image[..4]));
    Ok(())
}

#[tokio::test]
async fn skin_changes_share_a_bounded_fair_queue_with_list_additions() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut players = Vec::new();
    for (i, name) in ["Alice", "Bob", "Carol", "David"].iter().enumerate() {
        players.push(spawn_player(&game, name, &format!("b{i}"), i as u32 + 1).await?);
    }
    for _ in 0..3 {
        players[0].tick();
    }
    let mut seen = std::collections::HashSet::new();
    for full_id in ["first", "second"] {
        let frame = wire::encode(&[skin_change(full_id, 64, false)])?;
        for session in &mut players {
            session.receive(&frame).await?;
        }
        let updates: Vec<_> = players[0]
            .tick()
            .into_iter()
            .filter(|p| p.0[0] == 0x5d)
            .collect();
        assert_eq!(updates.len(), 2);
        for p in updates {
            seen.insert(p.0[1..17].to_vec());
        }
    }
    assert_eq!(seen.len(), 4);
    Ok(())
}

#[tokio::test]
async fn block_placement_uses_pose_height_above_feet() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    game.targeted(None, "give", "Alice dirt 4");
    let inventory = a.tick();
    let hand = &inventory.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let mut item = hand[2..hand.len() - 3].to_vec();
    // A pillar next to Bob allows placement directly over his feet.
    for y in [3, 4] {
        let mut p = place_block(&item, 2);
        p.0[8] = y * 2;
        let output = a.receive(&wire::encode(&[p])?).await?;
        assert_eq!(output[0].0[0], 0x32);
        item = output[0].0[5..].to_vec();
    }
    let mut side = place_block(&item, 2);
    side.0[8] = 10;
    side.0[10] = 5;
    let side = wire::encode(&[side])?;
    for flags in [vec![], vec![27]] {
        b.receive(&movement_input(&flags, 3.5)?).await?;
        let denied = a.receive(&side).await?;
        assert_eq!(&denied[0].0[..4], &[0x15, 6, 10, 0]);
        assert_eq!(&denied[1].0[7..9], &[2, 0]);
    }
    b.receive(&movement_input(&[28, 32], 3.5)?).await?;
    let accepted = a.receive(&side).await?;
    assert_eq!(accepted[0].0[0], 0x32);
    assert_eq!(&accepted[0].0[7..9], &[1, 0]);
    assert_eq!(&accepted[1].0[..4], &[0x15, 6, 10, 0]);
    Ok(())
}

#[tokio::test]
async fn sneaking_lowers_eye_for_block_reach_without_moving_feet() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    game.targeted(None, "give", "Alice oak_planks 1");
    game.targeted(None, "give", "Alice dirt 1");
    a.tick();
    // Horizontal distance 6.35. The dirt is 3.12 below standing eyes and
    // 2.81 below sneaking eyes. Only the latter is within seven blocks.
    let pick = wire::encode(&[Packet(vec![0x22, 14, 4, 0, 0, 0])])?;
    a.receive(&movement_input(&[], 1.15)?).await?;
    assert!(a.receive(&pick).await?.is_empty());
    a.receive(&movement_input(&[27], 1.15)?).await?;
    let selected = a.receive(&pick).await?;
    assert_eq!(selected[0].0[0], 0x1f);
    assert_eq!(&selected[0].0[selected[0].0.len() - 3..], &[1, 1, 0]);
    Ok(())
}

fn plugin_chat(line: &str) -> Result<Vec<u8>> {
    let mut p = Packet::new(9);
    p.raw(&[0, 1, 1]);
    p.string("Admin");
    p.string(line);
    p.raw(&[0, 0, 0]);
    wire::encode(&[p])
}

fn form_response(id: u32, data: Option<&str>, cancel: Option<u8>) -> Result<Vec<u8>> {
    let mut p = Packet::new(0x65);
    p.uint(id);
    p.raw(&[u8::from(data.is_some())]);
    if let Some(value) = data {
        p.string(value);
    }
    p.raw(&[u8::from(cancel.is_some())]);
    if let Some(reason) = cancel {
        p.raw(&[reason]);
    }
    wire::encode(&[p])
}

#[tokio::test]
async fn forms_are_scoped_to_session_and_plugin_and_consumed_once() -> Result<()> {
    use axolotl_sdk::{json, Action, Event};
    let mut game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let (sender, mut events) = mpsc::unbounded_channel();
    for owner in [0, 1] {
        let tx = sender.clone();
        game.listeners.push(crate::plugins::Listener::test(
            axolotl_sdk::Priority::Normal,
            true,
            move |ctx| match &ctx.event {
                Event::Join | Event::Quit => {
                    tx.send((owner, ctx.name.clone(), matches!(ctx.event, Event::Join)))
                        .unwrap();
                    vec![]
                }
                Event::Chat { message, cancelled } => {
                    assert_eq!(*cancelled, owner == 1);
                    assert_eq!(message, if owner == 0 { "!form" } else { "updated" });
                    vec![
                        Action::SetChat("updated".into()),
                        Action::CancelChat,
                        Action::SendForm {
                            tag: format!("tag{owner}"),
                            form: json!({"type":"custom_form","title":"Test","content":[]}),
                        },
                    ]
                }
                Event::FormResponse { tag, data } => {
                    assert_eq!(tag, &format!("tag{owner}"));
                    vec![
                        Action::Message(format!("{}:{owner}:{data}", ctx.name)),
                        Action::CloseForms,
                    ]
                }
                _ => vec![],
            },
        ));
    }
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    for name in ["Alice", "Bob"] {
        for owner in [0, 1] {
            assert_eq!(events.try_recv()?, (owner, name.to_owned(), true));
        }
    }
    a.tick();
    b.tick();
    let chat = plugin_chat("!form")?;
    let first = a.receive(&chat).await?;
    assert_eq!(first.len(), 2);
    assert_eq!(&first[0].0[..2], &[0x64, 0]);
    assert_eq!(&first[1].0[..2], &[0x64, 1]);
    assert!(!b.tick().iter().any(|p| p.0[0] == 9));
    let answer = form_response(1, Some("[true,1,\"hi\",null]\n"), None)?;
    assert!(b.receive(&answer).await?.is_empty());
    b.receive(&chat).await?;
    for (s, name) in [(&mut a, "Alice"), (&mut b, "Bob")] {
        let reply = s.receive(&answer).await?;
        assert_eq!(
            reply[0].0,
            crate::bedrock::chat::raw(&format!("{name}:1:[true,1,\"hi\",null]")).0
        );
        assert_eq!(reply[1].0, Packet::new(0x136).0);
        assert!(s.receive(&answer).await?.is_empty());
    }
    let close = a.receive(&form_response(0, None, Some(1))?).await?;
    assert_eq!(close[0].0, crate::bedrock::chat::raw("Alice:0:null").0);
    drop(a);
    for owner in [0, 1] {
        assert_eq!(events.try_recv()?, (owner, "Alice".into(), false));
    }
    Ok(())
}

#[tokio::test]
async fn form_response_requires_valid_bounded_flat_json() -> Result<()> {
    use axolotl_sdk::{json, Action, Event};
    let mut game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    game.listeners.push(crate::plugins::Listener::test(
        axolotl_sdk::Priority::Normal,
        true,
        |ctx| match &ctx.event {
            Event::Join => vec![Action::SendForm {
                tag: "modal".into(),
                form: json!({"type":"modal"}),
            }],
            Event::FormResponse { data, .. } => vec![Action::Message(data.to_string())],
            _ => vec![],
        },
    ));
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    assert!(a
        .receive(&form_response(77, Some("{"), None)?)
        .await?
        .is_empty());
    for invalid in [
        None,
        Some("{"),
        Some("[[1]]"),
        Some("{\"k\":{}}"),
        Some(&" ".repeat(10241)),
    ] {
        assert!(a.receive(&form_response(0, invalid, None)?).await.is_err());
    }
    let reply = a.receive(&form_response(0, Some("false"), None)?).await?;
    assert_eq!(reply[0].0, crate::bedrock::chat::raw("false").0);
    Ok(())
}

#[tokio::test]
async fn plugin_priority_order_and_cancelled_events() -> Result<()> {
    use crate::plugins::{order_listeners, Listener};
    use axolotl_sdk::{Action, Event, Priority};
    let mut game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let (sender, mut rx) = mpsc::unbounded_channel();
    for (priority, listen, number) in [
        (Priority::Monitor, true, 4),
        (Priority::High, true, 3),
        (Priority::Normal, false, 2),
        (Priority::Lowest, false, 0),
        (Priority::Lowest, true, 1),
    ] {
        let tx = sender.clone();
        game.listeners
            .push(Listener::test(priority, listen, move |event| {
                if let Event::Chat { message, cancelled } = &event.event {
                    tx.send((number, *cancelled)).unwrap();
                    match number {
                        0 => vec![Action::CancelChat],
                        3 if message == "allow" => vec![
                            Action::SetCancelled(false),
                            Action::SetChat("changed".into()),
                        ],
                        4 => vec![
                            Action::SetCancelled(!cancelled),
                            Action::SetChat("wrong".into()),
                        ],
                        _ => vec![],
                    }
                } else {
                    vec![]
                }
            }));
    }
    order_listeners(&mut game.listeners);
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    a.tick();
    for (line, blocked) in [("cancel", true), ("allow", false)] {
        a.receive(&plugin_chat(line)?).await?;
        for value in [(0, false), (1, true), (3, true), (4, blocked)] {
            assert_eq!(rx.try_recv()?, value);
        }
        assert!(rx.try_recv().is_err());
        let chat: Vec<_> = a.tick().into_iter().filter(|p| p.0[0] == 9).collect();
        if blocked {
            assert!(chat.is_empty());
        } else {
            assert_eq!(chat[0].0, crate::bedrock::chat::raw("<Alice> changed").0);
        }
    }
    Ok(())
}

#[tokio::test]
async fn plugin_veto_preserves_survival_inventory_and_delayed_break() -> Result<()> {
    use crate::plugins::Listener;
    use axolotl_sdk::{json, Action, Event, Priority};
    let mut game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
    let (sender, mut rx) = mpsc::unbounded_channel();
    game.listeners.push(Listener::test(
        Priority::Normal,
        false,
        move |event| match &event.event {
            Event::BlockPlace { block, .. } | Event::BlockBreak { block, .. } => {
                assert_eq!(event.name, "Alice");
                sender.send((block.position, block.name.clone())).unwrap();
                vec![
                    Action::SetCancelled(true),
                    Action::SendForm {
                        tag: "veto".into(),
                        form: json!({"type":"modal"}),
                    },
                ]
            }
            Event::FormResponse { tag, .. } => vec![Action::Message(tag.clone())],
            _ => vec![],
        },
    ));
    let mut a = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut b = spawn_player(&game, "Bob", "b2", 2).await?;
    a.tick();
    b.tick();
    game.targeted(None, "give", "Alice dirt 3");
    let inventory = a.tick();
    let hand = &inventory.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
    let placement = wire::encode(&[place_block(&hand[2..hand.len() - 3], 3)])?;
    let denied = a.receive(&placement).await?;
    assert_eq!(rx.try_recv()?, ([3, 4, 0], Some("minecraft:dirt".into())));
    assert_eq!(denied[0].0[0], 0x15);
    assert_eq!(&denied[1].0[7..9], &[3, 0]);
    assert!(a.tick().iter().any(|p| p.0.starts_with(&[0x64, 0])));
    assert_eq!(
        a.receive(&form_response(0, None, Some(0))?).await?[0].0,
        crate::bedrock::chat::raw("veto").0
    );
    let pos = [3, 3, 0];
    a.receive(&mining_input(&[(0, pos)])?).await?;
    for _ in 0..15 {
        game.tick_entities();
    }
    let finish = mining_input(&[(27, pos), (26, pos)])?;
    assert!(a.receive(&finish).await?.is_empty());
    assert!(rx.try_recv().is_err());
    for _ in 0..3 {
        game.tick_entities();
    }
    let denied = a.tick();
    assert_eq!(rx.try_recv()?, (pos, Some("minecraft:grass_block".into())));
    let update = denied.iter().find(|p| p.0[0] == 0x15).unwrap();
    assert_eq!(
        wire::Reader(&update.0[4..]).uint()?,
        crate::bedrock::world::GRASS_BLOCK as u32
    );
    assert!(!denied.iter().any(|p| p.0[0] == 0x0f));
    assert!(level_data(&denied, 2001)?.is_empty());
    assert!(denied.iter().any(|p| p.0.starts_with(&[0x64, 1])));
    assert!(!b
        .tick()
        .iter()
        .any(|p| matches!(p.0[0], 0x15 | 0x0f | 0x64)));
    assert!(game
        .targeted(None, "clear", "Alice dirt 0")
        .contains("Found 3"));
    Ok(())
}

#[tokio::test]
async fn summoned_pig_syncs_combat_and_drops_once_with_pvp_disabled() -> Result<()> {
    let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off\npvp=off").unwrap())?;
    let mut alice = spawn_player(&game, "Alice", "a1", 1).await?;
    let mut bob = spawn_player(&game, "Bob", "b2", 2).await?;
    alice.tick();
    bob.tick();
    assert!(game
        .targeted(None, "summon", "pig 0.5 4 2.5")
        .starts_with("Summoned"));
    assert!(game
        .targeted(None, "summon", "cow 100 4 100")
        .starts_with("Summoned"));
    let hit = |id, selected| {
        let mut p = Packet::new(0x1e);
        p.raw(&[0, 0, 3, 0]);
        p.uint(id);
        p.int(1);
        p.int(selected);
        p.raw(&[0; 33]);
        wire::encode(&[p])
    };
    // Prevent use of a guessed runtime ID before the actor was sent.
    alice.receive(&hit(3, 0)?).await?;
    for viewer in [&mut alice, &mut bob] {
        let packets = viewer.tick();
        assert_eq!(packets.len(), 1);
        assert!(packets[0].0.starts_with(b"\x0d\x06\x03\x0dminecraft:pig"));
        assert!(viewer.tick().is_empty());
    }
    alice.receive(&hit(3, 1)?).await?;
    alice.receive(&hit(4, 0)?).await?;
    alice.receive(&hit(2, 0)?).await?;
    assert!(bob.tick().is_empty());
    alice.receive(&hit(3, 0)?).await?;
    alice.receive(&hit(3, 0)?).await?;
    for viewer in [&mut alice, &mut bob] {
        let packets = viewer.tick();
        // The attack also updates Alice's exhaustion. Read only the pig's attributes.
        let pig = packets
            .iter()
            .find(|p| p.0.starts_with(&[0x1d, 3]))
            .unwrap();
        assert_eq!(
            current_attribute(std::slice::from_ref(pig), "health"),
            Some(9.)
        );
        assert!(packets.iter().any(|p| p.0 == [0x1b, 3, 2, 0, 0]));
        assert!(packets.iter().any(|p| p.0.starts_with(b"\x7b\x04hurt")));
    }
    for _ in 0..10 {
        game.tick_entities();
    }
    assert!(bob.tick().iter().any(|p| p.0.starts_with(&[0x12, 3])));
    assert!(game
        .targeted(None, "effect", "Alice strength 10 80")
        .contains("Applied"));
    alice.receive(&hit(3, 0)?).await?;
    alice.receive(&hit(3, 0)?).await?;
    for viewer in [&mut alice, &mut bob] {
        let packets = viewer.tick();
        assert!(packets.iter().any(|p| p.0 == [0x1b, 3, 3, 0, 0]));
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0xf).count(), 1);
        let pork = &packets.iter().find(|p| p.0[0] == 0xf).unwrap().0;
        assert_eq!(&pork[3..5], &262i16.to_le_bytes());
        assert!((1..=3).contains(&pork[5]));
        assert_eq!(packets.iter().filter(|p| p.0[0] == 0xd).count(), 1);
    }
    for _ in 0..20 {
        game.tick_entities();
    }
    assert!(alice.tick().iter().any(|p| p.0 == [0xe, 6]));
    assert!(bob.tick().iter().any(|p| p.0 == [0xe, 6]));
    Ok(())
}

#[tokio::test]
async fn storage_windows_place_open_transfer_and_close() -> Result<()> {
    for (name, ui) in [
        ("chest", 7),
        ("trapped_chest", 7),
        ("waxed_copper_chest", 7),
        ("ender_chest", 7),
        ("shulker_box", 30),
        ("pink_shulker_box", 30),
    ] {
        let game = crate::bedrock::Game::new(&Settings::parse("xbox-auth=off").unwrap())?;
        let mut player = spawn_player(&game, "Builder", "a1", 1).await?;
        player.tick();
        game.targeted(None, "give", &format!("Builder {name} 1"));
        let updates = player.tick();
        let equipment = &updates.iter().find(|p| p.0[0] == 0x1f).unwrap().0;
        let placement = wire::encode(&[place_block(&equipment[2..equipment.len() - 3], 3)])?;
        let response = player.receive(&placement).await?;
        let mut click = place_block(&response[0].0[5..], 3);
        click.0[8] = 8;
        let open = player.receive(&wire::encode(&[click])?).await?;
        assert_eq!(open[0].0, [0x2e, 2, 0, 6, 8, 0, 1], "{name}");
        assert_eq!(&open[1].0[..3], &[0x31, 2, 27]);
        game.tick_entities();
        assert!(player.tick().iter().any(|p| p.0 == [0x1a, 6, 8, 0, 2, 2]));
        game.targeted(None, "give", "Builder diamond 1");
        player.tick();
        let mut req = Packet::new(0x93);
        req.raw(&[1, 1, 1, 1, 1, 1, 12, 0, 0]);
        req.raw(&2i32.to_le_bytes());
        req.raw(&[ui, 0, 26]);
        req.raw(&[0; 9]);
        let request = wire::encode(&[req])?;
        let result = player.receive(&request).await?;
        assert_eq!(&result[0].0[..4], &[0x94, 1, 1, 0], "{name}");
        assert!(game
            .targeted(None, "clear", "Builder diamond 0")
            .contains("Found 0"));
        let close = player
            .receive(&wire::encode(&[Packet(vec![0x2f, 2, 0, 0])])?)
            .await?;
        assert_eq!(close[0].0, [0x2f, 2, 0, 0]);
        let rejected = player.receive(&request).await?;
        assert_eq!(rejected[0].0[3], 1);
        game.tick_entities();
        assert!(player.tick().iter().any(|p| p.0 == [0x1a, 6, 8, 0, 2, 0]));
    }
    Ok(())
}
