use std::time::{Duration, Instant};

/// One tick is 1/`PPQN` of a beat, matching MIDI clock.
pub type Tick = u64;

pub const PPQN: Tick = 24;

/// Anything driven by the clock; called once per tick, in order.
pub trait Ticked {
    fn tick(&mut self, now: Tick);
}

impl<F: FnMut(Tick)> Ticked for F {
    fn tick(&mut self, now: Tick) {
        self(now)
    }
}

/// How long before a deadline `sleep_until` stops sleeping and starts spinning.
const SPIN: Duration = Duration::from_millis(1);

/// A wall-clock tick source. Tick `n` is due `n` tick periods after start, so it never drifts.
pub struct RealClock {
    start: Instant,
    nanos_per_tick: f64,
    now: Tick,
}

impl RealClock {
    pub fn new(bpm: f64) -> Self {
        Self::starting_at(Instant::now(), bpm)
    }

    pub fn starting_at(start: Instant, bpm: f64) -> Self {
        RealClock {
            start,
            nanos_per_tick: 60e9 / (bpm * PPQN as f64),
            now: 0,
        }
    }

    /// The last tick delivered; 0 before the first.
    pub fn now(&self) -> Tick {
        self.now
    }

    pub fn deadline(&self, tick: Tick) -> Instant {
        self.start + Duration::from_nanos((tick as f64 * self.nanos_per_tick).round() as u64)
    }

    pub fn next_deadline(&self) -> Instant {
        self.deadline(self.now + 1)
    }

    /// Delivers every tick due at or before `at`, in order.
    pub fn deliver_due(&mut self, at: Instant, target: &mut impl Ticked) {
        while self.next_deadline() <= at {
            self.now += 1;
            target.tick(self.now);
        }
    }
}

/// Sleeps until shortly before `deadline`, then yields until it passes.
pub fn sleep_until(deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining > SPIN {
        std::thread::sleep(remaining - SPIN);
    }
    while Instant::now() < deadline {
        std::thread::yield_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn ticks_are_due_every_24th_of_a_beat() {
        let start = Instant::now();
        let clock = RealClock::starting_at(start, 120.0);
        assert_eq!(clock.deadline(0), start);
        assert_eq!(clock.deadline(1) - start, Duration::from_nanos(20_833_333));
        assert_eq!(clock.deadline(24) - start, 500 * MS);
        assert_eq!(clock.deadline(24 * 7200) - start, Duration::from_secs(3600));
        assert_eq!(clock.next_deadline(), clock.deadline(1));
    }

    #[test]
    fn delivers_each_due_tick_once_and_in_order() {
        let start = Instant::now();
        let mut clock = RealClock::starting_at(start, 120.0);
        let mut seen = Vec::new();
        clock.deliver_due(start + 20 * MS, &mut |t| seen.push(t));
        assert!(seen.is_empty());
        clock.deliver_due(start + 63 * MS, &mut |t| seen.push(t));
        assert_eq!(seen, vec![1, 2, 3]);
        clock.deliver_due(start + 63 * MS, &mut |t| seen.push(t));
        assert_eq!(seen, vec![1, 2, 3]);
        assert_eq!(clock.now(), 3);
        assert_eq!(clock.next_deadline(), clock.deadline(4));
    }

    #[test]
    fn sleep_until_returns_just_after_the_deadline() {
        for wait in [0, 1, 5] {
            let deadline = Instant::now() + wait * MS;
            sleep_until(deadline);
            let late = Instant::now() - deadline;
            assert!(late < 5 * MS, "{late:?} late after waiting {wait} ms");
        }
    }
}
