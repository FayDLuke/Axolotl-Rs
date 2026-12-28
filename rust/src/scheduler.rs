//! Main-thread scheduling based on TaskScheduler::addTask and mainThreadHeartbeat.
use std::collections::BTreeMap;
pub type TaskId = u64;
struct Task<T> {
    period: Option<u64>,
    run: Box<dyn FnMut(&mut T)>,
}
pub struct Scheduler<T> {
    queue: BTreeMap<(u64, TaskId), Task<T>>,
    tick: u64,
    next_id: TaskId,
    enabled: bool,
}
impl<T> Default for Scheduler<T> {
    fn default() -> Self {
        Self {
            queue: BTreeMap::new(),
            tick: 0,
            next_id: 0,
            enabled: true,
        }
    }
}
impl<T> Scheduler<T> {
    pub fn schedule(
        &mut self,
        delay: i32,
        period: i32,
        run: impl FnMut(&mut T) + 'static,
    ) -> TaskId {
        assert!(self.enabled, "disabled scheduler");
        let id = self.next_id;
        self.next_id += 1;
        let due = self.tick + delay.max(0) as u64;
        let period = (period >= 0).then_some(period.max(1) as u64);
        self.queue.insert(
            (due, id),
            Task {
                period,
                run: Box::new(run),
            },
        );
        id
    }
    pub fn cancel(&mut self, id: TaskId) {
        self.queue.retain(|(_, key), _| *key != id);
    }
    pub fn heartbeat(&mut self, tick: u64, ctx: &mut T) {
        assert!(self.enabled, "disabled scheduler");
        self.tick = tick;
        while self
            .queue
            .first_key_value()
            .is_some_and(|((due, _), _)| *due <= tick)
        {
            let ((_, id), mut task) = self.queue.pop_first().unwrap();
            (task.run)(ctx);
            if let Some(period) = task.period {
                self.queue.insert((tick + period, id), task);
            }
        }
    }
    pub fn shutdown(&mut self) {
        self.enabled = false;
        self.queue.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delay_period_cancel_and_skipped_ticks() {
        let mut s = Scheduler::default();
        let mut log = String::new();
        s.schedule(-1, -1, |l: &mut String| l.push('i'));
        let repeating = s.schedule(2, 0, |l| l.push('r'));
        s.schedule(2, -1, |l| l.push('d'));
        for tick in [1, 2, 6] {
            s.heartbeat(tick, &mut log)
        }
        s.cancel(repeating);
        s.heartbeat(7, &mut log);
        assert_eq!(log, "irdr");
    }
}
