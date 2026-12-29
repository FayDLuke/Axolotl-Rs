mod bedrock;
mod config;
mod nethernet;
mod network;
mod plugins;
mod scheduler;

use config::Settings;
use network::{Responses, ENGINE};
use plugins::Plugins;
use scheduler::Scheduler;
use socket2::{Domain, Socket, Type};
use std::{
    env, fs,
    io::{self, BufRead, Write},
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, RwLock,
    },
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Cache = Arc<RwLock<Responses>>;
const TICK: Duration = Duration::from_millis(50);

struct Server {
    settings: Settings,
    nethernet: Option<nethernet::Service>,
    plugins: Plugins,
    id: u64,
    cache: Cache,
}

impl Server {
    fn names(&self) -> Vec<String> {
        self.nethernet.as_ref().map_or_else(Vec::new, |n| n.names())
    }
    fn regenerate(&mut self) {
        let players = self.names();
        let (mut query, names) = self.plugins.regenerate(&self.settings, players.len());
        query.names = players;
        if let Some(n) = &self.nethernet {
            n.update(&query);
        }
        match Responses::build(&self.settings, &query, &names, self.id) {
            Ok(next) => *self.cache.write().unwrap() = next,
            Err(e) => eprintln!("Keeping previous responses: {e}"),
        }
    }
}

fn bind(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?
    }
    socket.bind(&address.into())?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(socket.into())
}

fn listen(
    socket: UdpSocket,
    cache: Cache,
    raknet: bool,
    secret: [u8; 16],
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0; 65535];
        while running.load(Ordering::Relaxed) {
            match socket.recv_from(&mut buf) {
                Ok((size, peer)) => {
                    if !raknet && !buf[..size].starts_with(b"\xfe\xfd") {
                        continue;
                    }
                    let reply = cache
                        .read()
                        .unwrap()
                        .reply(&buf[..size], peer.ip(), &secret);
                    if let Some(data) = reply {
                        let _ = socket.send_to(&data, peer);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => {
                    eprintln!("UDP receive failed: {e}");
                    running.store(false, Ordering::Relaxed);
                }
            }
        }
    })
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mut config = None;
    let mut paths = Vec::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config") => {
                config = Some(PathBuf::from(args.next().ok_or("missing properties path")?))
            }
            Some("--plugin") => paths.push(PathBuf::from(
                args.next().ok_or("missing trusted plugin path")?,
            )),
            Some("--help" | "-h") => {
                println!("axolotl-rs [--config server.properties] [--plugin TRUSTED_PATH]...\nBedrock discovery, Query and experimental NetherNet sessions.");
                return Ok(());
            }
            _ => return Err(format!("Unknown argument {arg:?}").into()),
        }
    }
    let data = match config {
        Some(path) => fs::read_to_string(path)?,
        None => match fs::read_to_string("server.properties") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            other => other?,
        },
    };
    let mut s = Settings::parse(&data)?;
    let nethernet::Config { transport, player } = nethernet::Config::read()?;
    let raknet = transport.enabled("raknet");
    let nn = transport.enabled("nethernet");
    if !nn && !raknet {
        return Err("No supported transport in pocketmine.yml".into());
    }
    let mut sockets = Vec::new();
    if raknet || s.query {
        let ipv4 = bind((s.ip, s.port).into())?;
        s.port = ipv4.local_addr()?.port();
        sockets.push(ipv4);
        if s.ipv6 {
            let ipv6 = bind((s.ip6, s.port6).into())?;
            s.port6 = ipv6.local_addr()?.port();
            sockets.push(ipv6);
        }
    }
    let id = getrandom::u64().map_err(|e| e.to_string())? >> 1;
    let mut secret = [0; 16];
    getrandom::fill(&mut secret).map_err(|e| e.to_string())?;
    let mut plugins = Plugins::default();
    for path in paths {
        plugins
            .load(&path, &s)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let (q, names) = plugins.regenerate(&s, 0);
    let cache = Arc::new(RwLock::new(Responses::build(&s, &q, &names, id)?));
    let nethernet = if nn
        && transport
            .nethernet
            .builtin_signaling
            .enabled
            .unwrap_or(true)
    {
        Some(nethernet::Service::start(
            &s,
            &q,
            &transport.nethernet,
            player,
        )?)
    } else {
        None
    };
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    ctrlc::set_handler(move || flag.store(false, Ordering::Relaxed))?;
    let mut workers = Vec::new();
    for socket in sockets {
        let addr = socket.local_addr()?;
        workers.push(listen(
            socket,
            cache.clone(),
            raknet,
            secret,
            running.clone(),
        ));
        println!("Listening on {addr} (UDP, player login unavailable)");
    }
    io::stdout().flush()?;
    let mut server = Server {
        settings: s,
        nethernet,
        plugins,
        id,
        cache,
    };
    let mut tasks = Scheduler::default();
    let query_task = tasks.schedule(20, 20, Server::regenerate);
    let mut autosave = true;
    let (tx, rx) = mpsc::sync_channel(16);
    thread::spawn(move || {
        for line in io::stdin()
            .lock()
            .lines()
            .map_while(std::result::Result::ok)
        {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut next = Instant::now();
    let mut tick = 0;
    while running.load(Ordering::Relaxed) {
        for line in rx.try_iter().take(16) {
            let line = line.trim().trim_start_matches('/');
            match line.to_ascii_lowercase().as_str() {
                "save-on" | "save-off" => {
                    autosave = line.eq_ignore_ascii_case("save-on");
                    println!("World autosave enabled: {autosave}");
                }
                "save-all" => {
                    if let Some(service) = &server.nethernet {
                        match service.save() {
                            Ok(count) => println!("Saved {count} changed chunks"),
                            Err(error) => eprintln!("World save failed: {error:#}"),
                        }
                    }
                }
                "stop" => running.store(false, Ordering::Relaxed),
                "version" | "ver" | "about" => println!(
                    "Axolotl-RS {} targeting {ENGINE}",
                    env!("CARGO_PKG_VERSION")
                ),
                "status" => {
                    if let Some(n) = &server.nethernet {
                        println!("{}", n.status())
                    } else {
                        println!("NetherNet disabled")
                    }
                }
                "list" => println!(
                    "{}",
                    bedrock::chat::list(&server.names(), server.settings.max_players)
                ),
                command if bedrock::targeted(command.split(' ').next().unwrap()) => {
                    let (cmd, args) = line.split_once(' ').unwrap_or((line, ""));
                    if let Some(n) = &server.nethernet {
                        println!("{}", n.targeted(&cmd.to_ascii_lowercase(), args));
                    } else {
                        eprintln!("No players online");
                    }
                }
                command if command.starts_with("say ") => {
                    let message = format!("[Server] {}", &line[4..]);
                    if let Some(n) = &server.nethernet {
                        n.announce(message);
                    } else {
                        println!("{message}")
                    }
                }
                "" => {}
                _ => eprintln!("Unsupported command: {line}"),
            }
        }
        tick += 1;
        tasks.heartbeat(tick, &mut server);
        if let Some(n) = &server.nethernet {
            n.tick_entities();
        }
        if autosave && tick % 6000 == 0 {
            if let Some(service) = &server.nethernet {
                service.autosave()
            }
        }
        next = (next + TICK).max(Instant::now());
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    tasks.cancel(query_task);
    tasks.shutdown();
    if let Some(service) = server.nethernet.take() {
        service.shutdown()?;
    }
    for worker in workers {
        worker.join().map_err(|_| "network worker panicked")?
    }
    Ok(())
}
