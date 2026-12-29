use super::{config::Signaling, Hub};
use anyhow::{ensure, Context, Result};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    body::Incoming,
    header::{self, HeaderName},
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use ipnet::IpNet;
use openssl::{
    pkey::PKey,
    ssl::{Ssl, SslAcceptor, SslMethod},
};
use std::{
    convert::Infallible,
    fs,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::Semaphore,
    time::timeout,
};
use tokio_openssl::SslStream;

pub struct Config {
    tls: Option<SslAcceptor>,
    trusted: Vec<IpNet>,
    header: HeaderName,
}

impl Config {
    pub fn new(s: &Signaling) -> Result<Arc<Self>> {
        let tls = match (&s.tls.certificate, &s.tls.key) {
            (None, None) => None,
            (Some(cert), Some(key)) => {
                let mut builder = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
                builder.set_certificate_chain_file(cert)?;
                let pass = s.tls.passphrase.as_deref().unwrap_or_default();
                let pass = if let Some(file) = pass.strip_prefix("file:") {
                    fs::read_to_string(file)?
                        .trim_end_matches(['\r', '\n'])
                        .to_owned()
                } else {
                    pass.to_owned()
                };
                let key = PKey::private_key_from_pem_passphrase(&fs::read(key)?, pass.as_bytes())?;
                builder.set_private_key(&key)?;
                builder.check_private_key()?;
                Some(builder.build())
            }
            _ => anyhow::bail!("Set both TLS certificate and key"),
        };
        let mut trusted = Vec::new();
        let proxy = &s.reverse_proxy;
        let mut header = HeaderName::from_static("x-forwarded-for");
        if proxy.enabled {
            for value in proxy.trusted_ips.iter().flatten() {
                trusted.push(match value.parse::<IpAddr>() {
                    Ok(ip) => IpNet::from(ip),
                    Err(_) => value.parse().context("invalid trusted-ips entry")?,
                });
            }
            ensure!(!trusted.is_empty(), "reverse proxy requires trusted-ips");
            if let Some(name) = &proxy.header {
                header = name.parse()?;
            }
        }
        Ok(Arc::new(Self {
            tls,
            trusted,
            header,
        }))
    }
    fn client(&self, peer: IpAddr, headers: &hyper::HeaderMap) -> Option<IpAddr> {
        let trusts = |ip: &IpAddr| self.trusted.iter().any(|block| block.contains(ip));
        if !trusts(&peer) {
            return Some(peer);
        }
        let mut values = headers.get_all(&self.header).iter();
        let raw = values.next()?.to_str().ok()?;
        if values.next().is_some() {
            return None;
        }
        let normalize = |s: &str| -> Option<IpAddr> {
            let v = s.trim();
            let ip = v
                .parse::<IpAddr>()
                .ok()
                .or_else(|| v.parse::<SocketAddr>().ok().map(|s| s.ip()))
                .or_else(|| v.strip_prefix('[')?.strip_suffix(']')?.parse().ok())?;
            Some(ip.to_canonical())
        };
        if self.header != "x-forwarded-for" {
            return normalize(raw);
        }
        let mut addr = peer;
        for part in raw.rsplit(',') {
            addr = normalize(part)?;
            if !trusts(&addr) {
                break;
            }
        }
        Some(addr)
    }
}

type Reply = Response<Full<Bytes>>;
fn response(code: u16, mime: &str, body: impl Into<Bytes>) -> Reply {
    let bytes = body.into();
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONNECTION, "close")
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Full::new(bytes))
        .unwrap()
}
fn error(code: u16) -> Reply {
    response(
        code,
        "text/plain; charset=utf-8",
        StatusCode::from_u16(code)
            .unwrap()
            .canonical_reason()
            .unwrap_or("Error"),
    )
}
async fn route(
    req: Request<Incoming>,
    hub: Arc<Hub>,
    config: Arc<Config>,
    ip: IpAddr,
    redirect: bool,
    trace: crate::bedrock::connection::JoinTrace,
) -> Reply {
    let headers = req.headers();
    if redirect {
        let Some(host) = headers
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse::<hyper::http::uri::Authority>().ok())
        else {
            return error(400);
        };
        if host.as_str().contains('@') {
            return error(400);
        }
        return Response::builder()
            .status(308)
            .header(
                header::LOCATION,
                format!(
                    "https://{host}{}",
                    req.uri().path_and_query().map_or("/", |p| p.as_str())
                ),
            )
            .body(Full::default())
            .unwrap_or_else(|_| error(400));
    }
    let path = req.uri().path();
    if path == "/v1/join" || path == "/v1/join/" {
        if !matches!(*req.method(), Method::GET | Method::HEAD) {
            return error(405);
        }
        let info = hub.info.read().unwrap();
        return response(200, "application/json", serde_json::to_vec(&*info).unwrap());
    }
    let Some(raw) = path.strip_prefix("/v1/join/") else {
        return error(404);
    };
    if req.method() != Method::POST {
        return error(405);
    }
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap()
                .trim()
                .eq_ignore_ascii_case("application/sdp")
        })
    {
        return error(415);
    }
    let Ok(id) = percent_encoding::percent_decode_str(raw).decode_utf8() else {
        return error(400);
    };
    if id.len() > 256 {
        return error(414);
    }
    if id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) || id.parse::<u64>().is_err() {
        return error(400);
    }
    if headers.contains_key(header::TRANSFER_ENCODING) {
        return error(400);
    }
    let Some(length) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<usize>().ok())
    else {
        return error(411);
    };
    if length > 65536 {
        return error(413);
    }
    let Some(ip) = config.client(ip, headers) else {
        return error(400);
    };
    let data = match timeout(
        Duration::from_secs(10),
        Limited::new(req.into_body(), 65536).collect(),
    )
    .await
    {
        Err(_) => return error(408),
        Ok(Err(_)) => return error(400),
        Ok(Ok(data)) => data.to_bytes(),
    };
    let result = match std::str::from_utf8(&data) {
        Ok(sdp) => hub.negotiate(ip, sdp, None, trace).await,
        Err(_) => Err(13),
    };
    match result {
        Ok(answer) => response(200, "application/sdp", answer.sdp),
        Err(code) => {
            trace.event(format_args!("SDP rejected code={code}"));
            response(500, "text/plain; charset=utf-8", code.to_string())
        }
    }
}

async fn serve<T: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: T,
    hub: Arc<Hub>,
    cfg: Arc<Config>,
    ip: IpAddr,
    redirect: bool,
) {
    let service = service_fn(move |req: Request<Incoming>| {
        use crate::bedrock::connection::JoinTrace;
        let trace = match (req.method(), req.uri().path()) {
            (&Method::GET | &Method::HEAD, "/v1/join" | "/v1/join/") => {
                let trace = JoinTrace::new();
                trace.event(format_args!("HTTP status probe received"));
                trace
            }
            (&Method::POST, path) if path.starts_with("/v1/join/") => {
                let trace = JoinTrace::new();
                trace.event(format_args!("HTTP join POST received"));
                trace
            }
            _ => JoinTrace::default(),
        };
        let result = route(req, hub.clone(), cfg.clone(), ip, redirect, trace);
        async move {
            let response = result.await;
            trace.event(format_args!("HTTP response={}", response.status().as_u16()));
            Ok::<_, Infallible>(response)
        }
    });
    let _ = http1::Builder::new()
        .keep_alive(false)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(5))
        .max_buf_size(16384)
        .serve_connection(TokioIo::new(stream), service)
        .await;
}
pub async fn listen(listener: TcpListener, hub: Arc<Hub>, cfg: Arc<Config>) {
    let slots = Arc::new(Semaphore::new(256));
    let mut stop = hub.stop.subscribe();
    loop {
        let accepted = tokio::select! {_=stop.changed()=>break,r=listener.accept()=>r};
        let Ok((stream, addr)) = accepted else { break };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let (cfg, hub) = (cfg.clone(), hub.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let _ = timeout(Duration::from_secs(35), async {
                if let Some(acceptor) = &cfg.tls {
                    let mut first = [0u8];
                    if !matches!(
                        timeout(Duration::from_secs(5), stream.peek(&mut first)).await,
                        Ok(Ok(1))
                    ) {
                        return;
                    }
                    if first[0] == 0x16 {
                        let Ok(ssl) = Ssl::new(acceptor.context()) else {
                            return;
                        };
                        let Ok(mut conn) = SslStream::new(ssl, stream) else {
                            return;
                        };
                        if matches!(
                            timeout(Duration::from_secs(5), Pin::new(&mut conn).accept()).await,
                            Ok(Ok(()))
                        ) {
                            serve(conn, hub, cfg, addr.ip(), false).await;
                        }
                        return;
                    }
                    serve(stream, hub, cfg, addr.ip(), true).await;
                } else {
                    serve(stream, hub, cfg, addr.ip(), false).await;
                }
            })
            .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_trusted_proxy_hops_affect_client_address() {
        let s: Signaling = serde_yaml::from_str(
            "reverse-proxy:\n  enabled: true\n  trusted-ips: [127.0.0.1, 10.0.0.0/8]",
        )
        .unwrap();
        let cfg = Config::new(&s).unwrap();
        let mut headers = hyper::HeaderMap::new();
        let peer = "127.0.0.1".parse().unwrap();
        assert_eq!(cfg.client(peer, &headers), None);
        headers.insert(
            "x-forwarded-for",
            "192.0.2.111, 192.0.2.7, 10.0.0.1".parse().unwrap(),
        );
        assert_eq!(
            cfg.client(peer, &headers),
            Some("192.0.2.7".parse().unwrap())
        );
        let direct = "192.0.2.123".parse().unwrap();
        assert_eq!(cfg.client(direct, &headers), Some(direct));
    }
}
