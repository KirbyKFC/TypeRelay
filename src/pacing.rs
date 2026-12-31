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
