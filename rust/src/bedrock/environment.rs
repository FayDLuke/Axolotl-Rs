//! Per-world clock and difficulty shared by all transports.
use super::wire::Packet;
use crate::config::difficulty;

#[derive(Clone, Copy, Debug)]
pub(super) struct Environment {
    pub time: i64,
    pub difficulty: u8,
    stopped: bool,
    ticks: u8,
    revision: u64,
}

impl Environment {
    pub fn new(time: i64, difficulty: u8) -> Self {
        Self {
            time,
            difficulty,
            stopped: false,
            ticks: 0,
            revision: 0,
        }
    }

    pub fn tick(&mut self) {
        if !self.stopped {
            self.time = self.time.wrapping_add(1);
        }
        self.ticks += 1;
        if self.ticks == 200 {
            self.ticks = 0;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn sync(&mut self, current: Self, out: &mut Vec<Packet>) {
        if self.revision != current.revision {
            let mut p = Packet::new(0x0a);
            p.int(current.time as i32);
            out.push(p);
        }
        if self.difficulty != current.difficulty {
            let mut p = Packet::new(0x3c);
            p.uint(current.difficulty.into());
            out.push(p);
        }
        *self = current;
    }

    pub fn set_difficulty(&mut self, args: &str, hardcore: bool) -> Result<String, &'static str> {
        let value = difficulty(args).ok_or("Usage: /difficulty <peaceful|easy|normal|hard>")?;
        self.difficulty = if hardcore { 3 } else { value };
        Ok(format!("Set difficulty to {}", self.difficulty))
    }

    pub fn time_command(&mut self, args: &str) -> Result<String, &'static str> {
        const USAGE: &str = "Usage: /time <start|stop|query|set <time>|add <ticks>>";
        let mut args = args.split_whitespace();
        let action = args.next().ok_or(USAGE)?;
        let value = args.next();
        if args.next().is_some() {
            return Err(USAGE);
        }
        let number = |s: &str| s.parse::<i64>().ok().filter(|i| *i >= 0).ok_or(USAGE);
        let message = match (action, value) {
            ("query", None) => return Ok(format!("Time is {}", self.time)),
            ("start", None) => {
                self.stopped = false;
                "Restarted the time".into()
            }
            ("stop", None) => {
                self.stopped = true;
                "Stopped the time".into()
            }
            ("set", Some(s)) => {
                self.time = match s {
                    "day" => 1000,
                    "noon" => 6000,
                    "sunset" => 12000,
                    "night" => 13000,
                    "midnight" => 18000,
                    "sunrise" => 23000,
                    _ => number(s)?,
                };
                format!("Set time to {}", self.time)
            }
            ("add", Some(s)) => {
                let delta = number(s)?;
                self.time = self.time.checked_add(delta).ok_or("Time out of range")?;
                format!("Added {delta} to time")
            }
            _ => return Err(USAGE),
        };
        self.revision = self.revision.wrapping_add(1);
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn time_wrap_and_invalid_parameters() {
        let mut state = Environment::new(i64::MAX, 2);
        for args in ["set -1", "add 1", "add -1", "set dusk", "stop extra", ""] {
            assert!(state.time_command(args).is_err());
        }
        assert_eq!(state.revision, 0);
        state.tick();
        assert_eq!(state.time, i64::MIN);
        assert!(state.set_difficulty("harder", false).is_err());
        assert_eq!(state.difficulty, 2);
        state.set_difficulty("p", true).unwrap();
        assert_eq!(state.difficulty, 3);
    }
}
