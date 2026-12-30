//! Bounded, opt-in timings. A span can cross an await, but never holds a lock.
use super::{atomic_write, commands::argument, Game};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default, Serialize, Clone)]
struct Sample {
    calls: u64,
    total_ns: u64,
    max_ns: u64,
}

#[derive(Default)]
pub(super) struct Timings {
    // Odd while enabled. Only accept spans from the current recording.
    generation: AtomicU64,
    samples: Mutex<BTreeMap<&'static str, Sample>>,
}

pub(super) struct Span<'a> {
    recorder: &'a Timings,
    generation: u64,
    name: &'static str,
    start: Instant,
}

impl Drop for Span<'_> {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let mut samples = self.recorder.samples.lock().unwrap();
        if self.recorder.generation.load(Ordering::Relaxed) == self.generation {
            let sample = samples.entry(self.name).or_default();
            sample.calls = sample.calls.saturating_add(1);
            sample.total_ns = sample.total_ns.saturating_add(elapsed);
            sample.max_ns = sample.max_ns.max(elapsed);
        }
    }
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn unique() -> Result<String, &'static str> {
    let nonce = getrandom::u64().map_err(|_| "Failed to generate report name")?;
    Ok(format!("{}-{nonce:016x}", timestamp()))
}
fn write(path: PathBuf, report: Value) -> Result<String, &'static str> {
    let bytes = serde_json::to_vec_pretty(&report).map_err(|_| "Failed to encode report")?;
    fs::create_dir_all(path.parent().unwrap()).map_err(|_| "Cannot create report directory")?;
    atomic_write(&path, &bytes, false).map_err(|_| "Cannot create report without overwriting")?;
    Ok(format!("Report saved to {}", path.display()))
}

impl Timings {
    pub fn measure(&self, name: &'static str) -> Option<Span<'_>> {
        let generation = self.generation.load(Ordering::Relaxed);
        (generation & 1 != 0).then(|| Span {
            recorder: self,
            generation,
            name,
            start: Instant::now(),
        })
    }

    fn command(&self, mode: &str) -> Result<String, &'static str> {
        let mut samples = self.samples.lock().unwrap();
        let generation = self.generation.load(Ordering::Relaxed);
        let enabled = generation & 1 != 0;
        match mode.to_ascii_lowercase().as_str() {
            "on" if enabled => Ok("Timings already enabled".into()),
            "on" | "reset" if enabled || mode.eq_ignore_ascii_case("on") => {
                samples.clear();
                self.generation
                    .store((generation + 1) | 1, Ordering::Relaxed);
                Ok(if enabled {
                    "Timings reset"
                } else {
                    "Timings enabled"
                }
                .into())
            }
            "off" => {
                if enabled {
                    self.generation.store(generation + 1, Ordering::Relaxed);
                }
                samples.clear();
                Ok("Timings disabled".into())
            }
            "reset" | "report" | "merged" if !enabled => Err("Timings disabled"),
            "report" | "merged" => {
                let snapshot = samples.clone();
                drop(samples);
                write(
                    PathBuf::from("timings").join(format!("{}.json", unique()?)),
                    json!({"unix_seconds": timestamp(), "samples": snapshot}),
                )
            }
            _ => Err("Usage: /timings <on|off|reset|report|merged>"),
        }
    }
}

fn rss_kib() -> Option<u64> {
    fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| {
            line.strip_prefix("VmRSS:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
}
impl Game {
    pub(super) fn diagnostic(&self, cmd: &str, args: &str) -> Result<String, &'static str> {
        match cmd {
            "timings" => self.timings.command(args),
            "gc" if args.is_empty() => {
                let (sections, bytes) = self.terrain.compact();
                self.players.lock().unwrap().shrink_to_fit();
                Ok(format!(
                    "Compacted {sections} sections, reduced edit capacity by {bytes} bytes"
                ))
            }
            "gc" => Err("Usage: /gc"),
            "dumpmemory" => {
                let dir = if args.is_empty() {
                    PathBuf::from("memory_dumps").join(unique()?)
                } else if let Some((dir, "")) = argument(args) {
                    PathBuf::from(dir)
                } else {
                    return Err("Usage: /dumpmemory [path]");
                };
                let (sessions, active) = {
                    let players = self.players.lock().unwrap();
                    (players.len(), players.values().filter(|p| p.active).count())
                };
                write(
                    dir.join("memory.json"),
                    json!({
                        "unix_seconds":timestamp(), "rss_kib":rss_kib(),
                        "server":self.metrics.summary(), "sessions":sessions, "active_players":active,
                        "plugins":self.plugin_names.read().unwrap().len(),
                        "items_and_orbs":self.drops.count(), "terrain":self.terrain.counts(),
                    }),
                )
            }
            _ => Err("Unknown command"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    #[test]
    fn spans_do_not_cross_resets() {
        let t = Timings::default();
        assert!(t.measure("tick").is_none());
        assert!(t.command("report").is_err());
        t.command("ON").unwrap();
        let old = t.measure("tick").unwrap();
        t.command("reset").unwrap();
        drop(old);
        assert!(t.samples.lock().unwrap().is_empty());
        drop(t.measure("tick"));
        assert_eq!(t.samples.lock().unwrap()["tick"].calls, 1);
        let old = t.measure("tick").unwrap();
        t.command("off").unwrap();
        assert!(t.command("reset").is_err());
        t.command("on").unwrap();
        drop(old);
        assert!(t.samples.lock().unwrap().is_empty());
    }

    #[test]
    fn diagnostics_permissions() -> anyhow::Result<()> {
        let mut game = Game::new(&Settings::parse("").unwrap())?;
        game.access
            .get_mut()
            .unwrap()
            .operators
            .insert("tester".into());
        for cmd in ["dumpmemory", "timings", "gc"] {
            assert!(game.targeted(Some("guest"), cmd, "").contains("permission"));
        }
        let op = Some("Tester");
        assert!(game
            .targeted(op, "dumpmemory", "bad args")
            .contains("permission"));
        assert_eq!(game.targeted(op, "help", "dumpmemory"), "Unknown command");
        assert!(game
            .targeted(None, "help", "dumpmemory")
            .contains("/dumpmemory"));
        assert!(game.targeted(op, "gc", "").contains("Compacted"));
        assert!(game.targeted(op, "timings", "on").contains("enabled"));
        Ok(())
    }
}
