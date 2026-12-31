use crate::{config::Settings, network::QueryInfo};
use axolotl_sdk::{
    Action, Counts, ListenerOptions, OptionsHook, PlayerEvent, PlayerHook, Priority, QueryHook,
    MAX_PLAYER_OUTPUT,
};
use libloading::Library;
use std::sync::Arc;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

struct Php {
    child: Child,
    replies: Receiver<String>,
}

impl Php {
    fn start(path: &Path, s: &Settings) -> io::Result<(Self, String)> {
        let code = include_str!("../php/bridge.php")
            .strip_prefix("<?php")
            .unwrap();
        let mut child = Command::new("php")
            .args([
                "-d",
                "display_errors=stderr",
                "-d",
                "phar.readonly=1",
                "-r",
                code,
                "--",
            ])
            .arg(path)
            .arg(s.max_players.to_string())
            .arg(&s.motd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (tx, replies) = mpsc::sync_channel(1);
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        thread::spawn(move || loop {
            let mut line = String::new();
            if reader.by_ref().take(262144).read_line(&mut line).is_err()
                || !line.ends_with('\n')
                || tx.send(line).is_err()
            {
                break;
            }
        });
        let process = Self { child, replies };
        let (name, version): (String, String) = process.read(Duration::from_secs(3))?;
        Ok((process, format!("{} {}", clean(&name), clean(&version))))
    }

    fn read<T: serde::de::DeserializeOwned>(&self, timeout: Duration) -> io::Result<T> {
        let line = self
            .replies
            .recv_timeout(timeout)
            .map_err(io::Error::other)?;
        Ok(serde_json::from_str(&line)?)
    }

    fn apply(&mut self, info: &mut QueryInfo) -> io::Result<()> {
        let input = self.child.stdin.as_mut().unwrap();
        let mut data = serde_json::to_vec(info)?;
        data.push(b'\n');
        input.write_all(&data)?;
        let next: QueryInfo = self.read(Duration::from_millis(300))?;
        if next.name.contains('\0')
            || next.world.contains('\0')
            || next.name.len() + next.world.len() > 8192
        {
            return Err(io::Error::other("invalid QueryInfo"));
        }
        *info = next;
        Ok(())
    }
}

impl Drop for Php {
    fn drop(&mut self) {
        // EOF invokes onDisable. Bound the wait for a stalled listener.
        drop(self.child.stdin.take());
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(250) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn clean(value: &str) -> String {
    value.replace([';', ':'], "").replace(' ', "_")
}

type Callback = Arc<dyn Fn(&PlayerEvent) -> Vec<Action> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Listener {
    options: ListenerOptions,
    callback: Callback,
}

impl Listener {
    pub(crate) fn call(&self, event: &PlayerEvent) -> Vec<Action> {
        if self.options.handle_cancelled == 0 && event.event.cancelled() {
            return Vec::new();
        }
        let mut actions = (self.callback)(event);
        if self.options.priority == Priority::Monitor as u8 {
            actions.retain(|a| {
                !matches!(
                    a,
                    Action::SetCancelled(_) | Action::SetChat(_) | Action::CancelChat
                )
            });
        }
        actions
    }
    #[cfg(test)]
    pub(crate) fn test(
        priority: Priority,
        handle_cancelled: bool,
        f: impl Fn(&PlayerEvent) -> Vec<Action> + Send + Sync + 'static,
    ) -> Self {
        Self {
            options: ListenerOptions {
                priority: priority as u8,
                handle_cancelled: handle_cancelled as u8,
            },
            callback: Arc::new(f),
        }
    }
}

pub(crate) fn order_listeners(listeners: &mut [Listener]) {
    listeners.sort_by_key(|l| std::cmp::Reverse(l.options.priority));
}

fn listener(library: Arc<Library>, callback: PlayerHook) -> Callback {
    Arc::new(move |event| {
        // Sessions can outlive the main plugin list at shutdown.
        let _keep_loaded = &library;
        let Ok(input) = serde_json::to_vec(event) else {
            return Vec::new();
        };
        let mut result = vec![0; MAX_PLAYER_OUTPUT];
        // SAFETY: a trusted SDK v1 export is given live, disjoint buffers.
        let n = unsafe {
            callback(
                input.as_ptr(),
                input.len(),
                result.as_mut_ptr(),
                result.len(),
            )
        };
        if n == 0 {
            return Vec::new();
        }
        result
            .get(..n)
            .and_then(|s| serde_json::from_slice(s).ok())
            .unwrap_or_default()
    })
}

enum Hook {
    Native {
        _library: Arc<Library>,
        query: Option<QueryHook>,
        player: Option<Listener>,
    },
    Php(Php),
}

#[derive(Default)]
pub struct Plugins(Vec<(String, Hook)>);
impl Plugins {
    pub fn load(&mut self, path: &Path, s: &Settings) -> Result<(), Box<dyn std::error::Error>> {
        let path = path.canonicalize()?;
        let (name, hook) = match path.extension().and_then(|s| s.to_str()) {
            Some("phar") => {
                let (php, name) = Php::start(&path, s)?;
                (name, Hook::Php(php))
            }
            Some(std::env::consts::DLL_EXTENSION) => {
                // SAFETY: the operator explicitly selects a trusted SDK v1 library.
                // Its exports must implement the corresponding SDK function types.
                let library = Arc::new(unsafe { Library::new(&path)? });
                let query = unsafe {
                    library
                        .get::<QueryHook>(b"axolotl_query_v1")
                        .ok()
                        .map(|s| *s)
                };
                let options = unsafe { library.get::<OptionsHook>(b"axolotl_player_options_v1") }
                    .map(|f| f())
                    .unwrap_or(ListenerOptions {
                        priority: Priority::Normal as u8,
                        handle_cancelled: 0,
                    });
                if options.priority > Priority::Lowest as u8 || options.handle_cancelled > 1 {
                    return Err("invalid SDK listener options".into());
                }
                let player = unsafe {
                    library
                        .get::<PlayerHook>(b"axolotl_player_v1")
                        .ok()
                        .map(|s| Listener {
                            options,
                            callback: listener(library.clone(), *s),
                        })
                };
                if query.is_none() && player.is_none() {
                    return Err("native plugin has no supported SDK v1 hooks".into());
                }
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or("invalid plugin filename")?;
                (
                    format!("{} v1", clean(name)),
                    Hook::Native {
                        _library: library,
                        query,
                        player,
                    },
                )
            }
            _ => return Err("expected .phar or native library".into()),
        };
        eprintln!("Enabled {name}");
        self.0.push((name, hook));
        Ok(())
    }
    pub fn listeners(&self) -> Vec<Listener> {
        let mut ordered: Vec<_> = self
            .0
            .iter()
            .filter_map(|(_, hook)| match hook {
                Hook::Native { player, .. } => player.clone(),
                Hook::Php(_) => None,
            })
            .collect();
        order_listeners(&mut ordered);
        ordered
    }
    pub fn regenerate(&mut self, s: &Settings, players: usize) -> (QueryInfo, Vec<String>) {
        let mut q = QueryInfo::new(s);
        q.players = players as i64;
        self.0.retain_mut(|(name, hook)| {
            match hook {
                Hook::Native { query: None, .. } => {}
                Hook::Native {
                    query: Some(query), ..
                } => {
                    let result = query(Counts {
                        players: q.players,
                        max_players: q.max_players,
                    });
                    q.players = result.players;
                    q.max_players = result.max_players;
                }
                Hook::Php(worker) => {
                    if let Err(e) = worker.apply(&mut q) {
                        eprintln!("Disabling {name}: {e}");
                        return false;
                    }
                }
            }
            true
        });
        (q, self.0.iter().map(|(name, _)| name.clone()).collect())
    }
}
