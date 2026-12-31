//! QPC tick scheduling and transport-independent safety decisions.
use crate::invalid;
use std::{
    io::Result,
    sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
};

pub struct Control {
    pub rate: AtomicU32,
    pub paused: AtomicBool,
    pub stopped: AtomicBool,
}
#[derive(Debug, PartialEq)]
pub enum State {
    Run,
    Paused,
}
impl Control {
    pub fn new(rate: u32) -> Self {
        Self {
            rate: AtomicU32::new(rate.min(10000)),
            paused: false.into(),
            stopped: false.into(),
        }
    }
    pub fn check(&self, focused: bool) -> Result<State> {
        if self.stopped.load(SeqCst) {
            return Err(invalid("已取消"));
        }
        if !focused {
            return Err(invalid("目标失焦或已关闭，已停止"));
        }
        Ok(if self.paused.load(SeqCst) {
            State::Paused
        } else {
            State::Run
        })
    }
}

pub fn batch_size(batch: u32, rate: u32, single: bool) -> usize {
    if single {
        return 1;
    }
    let limit = batch.clamp(1, 64);
    if rate == 0 {
        limit as usize
    } else {
        limit.min(rate.div_ceil(100)).min(4) as usize
    }
}

/// Count only balanced pairs. The index is the *up* event to submit for a stranded down.
pub fn submitted(requested: usize, events: usize) -> (usize, Option<usize>) {
    let n = events.min(requested * 2);
    (n / 2, (n % 2 == 1).then_some(n))
}

/// Target period and guard time on each side of a shifted key, in clock ticks.
/// The guard fits inside the period. Zero speed means no scheduled waiting.
pub fn auto_timing(freq: i64, rate: u32) -> (i64, i64) {
    if rate == 0 {
        return (0, 0);
    }
    let period = freq / i64::from(rate);
    (period, (period / 8).min(freq / 200))
}

pub struct Pacer {
    freq: i64,
    due: i64,
    remainder: i64,
    rate: u32,
}
impl Pacer {
    pub fn new(freq: i64) -> Self {
        Self {
            freq,
            due: 0,
            remainder: 0,
            rate: 0,
        }
    }
    pub fn reset(&mut self) {
        self.due = 0;
        self.remainder = 0;
    }
    pub fn shift_ticks(&self) -> i64 {
        auto_timing(self.freq, self.rate).1
    }
    pub fn remaining(&mut self, now: i64, rate: u32) -> i64 {
        if self.rate != rate {
            self.reset();
            self.rate = rate
        }
        (self.due - now).max(0)
    }
    // Keep the fractional ticks across batches. A long stall never creates credit.
    pub fn sent(&mut self, now: i64, n: usize) {
        if self.rate == 0 {
            return;
        }
        let r = self.rate as i64;
        let ticks = n as i64 * self.freq;
        if self.due == 0 || now - self.due > (ticks / r / 2).clamp(self.freq / 1000, self.freq / 50)
        {
            self.due = now;
            self.remainder = 0;
        }
        let sum = ticks + self.remainder;
        self.due += sum / r;
        self.remainder = sum % r;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_batch_respects_speed_cap_and_manual_delay() {
        for (rate, expected) in [
            (0, 16),
            (1, 1),
            (100, 1),
            (101, 2),
            (300, 3),
            (500, 4),
            (10_000, 4),
        ] {
            assert_eq!(batch_size(16, rate, false), expected);
            assert_eq!(batch_size(2, rate, false), expected.min(2));
            assert_eq!(batch_size(16, rate, true), 1);
        }
        assert_eq!(batch_size(64, 0, false), 64);
    }

    #[test]
    fn high_rates_preserve_fractional_ticks_across_batches() {
        let freq = 10_000_000;
        for rate in [1001, 1500, 2000, 3333, 5000, 9999, 10000] {
            for batch in [1, 4] {
                let mut clock = Pacer::new(freq);
                let mut now = 1;
                let mut count = 0;
                while count < rate {
                    assert_eq!(clock.remaining(now, rate), 0);
                    let n = batch.min(rate - count);
                    clock.sent(now, n as usize);
                    let wait = clock.remaining(now, rate);
                    assert!(wait > 0);
                    now += wait;
                    count += n;
                }
                assert_eq!(now - 1, freq);
            }
        }
    }

    #[test]
    fn automatic_delays_follow_live_speed_changes() {
        let mut clock = Pacer::new(10_000_000);
        for (rate, period, shift) in [
            (500, 20_000, 2_500),
            (1000, 10_000, 1_250),
            (1001, 9_990, 1_248),
            (2000, 5_000, 625),
            (5000, 2_000, 250),
            (10_000, 1_000, 125),
            (1, 10_000_000, 50_000),
            (0, 0, 0),
        ] {
            assert_eq!(clock.remaining(100, rate), 0);
            assert_eq!(clock.shift_ticks(), shift);
            clock.sent(100, 1);
            assert_eq!(clock.remaining(100, rate), period);
        }
    }
}
