use std::{ptr::null, thread, time::Duration};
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
}
impl Timer {
    pub fn new() -> Self {
        let mut freq = 0;
        // Windows 10+ always provides a monotonic QPC. Older builds may reject flag 2.
        unsafe {
            QueryPerformanceFrequency(&mut freq);
            let mut handle = CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                0x100002,
            );
            if handle.is_null() {
                handle = CreateWaitableTimerExW(null(), null(), 0, 0x100002)
            }
            Self { freq, handle }
        }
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
        thread::sleep(Duration::from_millis(
            (ticks * 1000 / self.freq).clamp(1, 10) as u64,
        ));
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
