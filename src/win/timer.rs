use std::ptr::{null, null_mut};
use typerelay::settings::TimerMode;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{Performance::*, Threading::*},
};

pub fn ticks() -> i64 {
    let mut n = 0;
    unsafe {
        QueryPerformanceCounter(&mut n);
    }
    n
}

pub struct Timer {
    pub freq: i64,
    handle: HANDLE,
    auto: bool,
}
impl Timer {
    pub fn new(mode: TimerMode) -> Self {
        let mut freq = 0;
        // Windows 10+ always provides a monotonic QPC. Older builds may reject flag 2.
        unsafe {
            QueryPerformanceFrequency(&mut freq);
            let mut handle = null_mut();
            if mode == TimerMode::Auto {
                handle = CreateWaitableTimerExW(
                    null(),
                    null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    0x100002,
                );
            }
            if mode != TimerMode::Sleep && handle.is_null() {
                handle = CreateWaitableTimerExW(null(), null(), 0, 0x100002)
            }
            Self {
                freq,
                handle,
                auto: mode == TimerMode::Auto,
            }
        }
    }
    /// A timer wake-up can cost more than the Shift guard itself at high
    /// rates. Limit active waiting to short modifier transitions, never to
    /// the regular pacing loop, file batches, or a user-selected sleep mode.
    pub fn short_guard(&self, due: i64) -> bool {
        if !self.auto || due - ticks() > self.freq / 8000 {
            return false;
        }
        while ticks() < due {
            std::hint::spin_loop();
        }
        true
    }

    /// Bound a single wait so the caller can re-check stop, pause, focus and speed.
    pub fn wait(&self, remaining: i64) {
        let ticks = remaining.min(self.freq / 100).max(1);
        let relative = -((ticks * 10_000_000 + self.freq - 1) / self.freq);
        if !self.handle.is_null()
            && unsafe {
                SetWaitableTimer(self.handle, &relative, 0, None, null(), 0) != 0
                    && WaitForSingleObject(self.handle, 20) == 0
            }
        {
            return;
        }
        unsafe { Sleep((ticks * 1000 / self.freq).clamp(1, 10) as u32) }
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}
