//! Five one-second samples, matching Network's BidirectionalBandwidthStatsTracker.
use std::{sync::Mutex, time::Instant};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Traffic {
    pub sent: u64,
    pub received: u64,
}
impl Traffic {
    pub fn delta(&mut self, now: Self) -> Self {
        let delta = Self {
            sent: now.sent.saturating_sub(self.sent),
            received: now.received.saturating_sub(self.received),
        };
        *self = now;
        delta
    }
    fn add(&mut self, other: Self) {
        self.sent = self.sent.saturating_add(other.sent);
        self.received = self.received.saturating_add(other.received);
    }
}
struct History {
    total: Traffic,
    current: Traffic,
    samples: [Traffic; 5],
    index: usize,
    last: Instant,
    tps: Option<f64>,
}
impl History {
    fn average(&self) -> Traffic {
        let mut sum = Traffic::default();
        for sample in self.samples {
            sum.add(sample)
        }
        let len = self.samples.len() as u64;
        Traffic {
            sent: sum.sent / len,
            received: sum.received / len,
        }
    }
    fn rotate(&mut self, now: Instant) {
        let seconds = now.duration_since(self.last).as_secs_f64();
        if seconds > 0.0 {
            self.tps = Some((20.0 / seconds).min(20.0));
        }
        self.last = now;
        self.samples[self.index] = std::mem::take(&mut self.current);
        self.index = (self.index + 1) % self.samples.len();
    }
}

pub struct Metrics {
    start: Instant,
    history: Mutex<History>,
}
impl Default for Metrics {
    fn default() -> Self {
        let start = Instant::now();
        Self {
            start,
            history: Mutex::new(History {
                total: Traffic::default(),
                current: Traffic::default(),
                samples: Default::default(),
                index: 0,
                last: start,
                tps: None,
            }),
        }
    }
}
impl Metrics {
    pub fn record(&self, delta: Traffic) {
        let mut history = self.history.lock().unwrap();
        history.current.add(delta);
        history.total.add(delta);
    }
    pub fn rotate(&self) {
        self.history.lock().unwrap().rotate(Instant::now());
    }
    pub fn summary(&self) -> String {
        let history = self.history.lock().unwrap();
        let average = history.average();
        let uptime = self.start.elapsed().as_secs();
        let tps = history
            .tps
            .map(|t| format!("{t:.2}"))
            .unwrap_or_else(|| "pending".into());
        format!(
            "Uptime {uptime}s | TPS {tps} | NetherNet upload {:.2} KiB/s, download {:.2} KiB/s",
            average.sent as f64 / 1024.0,
            average.received as f64 / 1024.0
        )
    }
    #[cfg(test)]
    pub fn total(&self) -> Traffic {
        self.history.lock().unwrap().total
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rolling_traffic_handles_disconnected_peers() {
        let metrics = Metrics::default();
        let mut first = Traffic::default();
        let mut second = Traffic::default();
        let sample = Traffic {
            sent: 500,
            received: 200,
        };
        metrics.record(first.delta(sample));
        metrics.record(first.delta(sample));
        metrics.record(second.delta(sample));
        metrics.rotate();
        assert_eq!(
            metrics.history.lock().unwrap().average(),
            Traffic {
                sent: 200,
                received: 80
            }
        );
        for _ in 0..4 {
            metrics.rotate()
        }
        assert_eq!(metrics.history.lock().unwrap().average().sent, 200);
        metrics.rotate();
        assert_eq!(
            metrics.history.lock().unwrap().average(),
            Traffic::default()
        );
        assert_eq!(
            metrics.total(),
            Traffic {
                sent: 1000,
                received: 400
            }
        );
        assert_eq!(first.delta(Traffic::default()), Traffic::default());
    }
}
