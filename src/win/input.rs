//! All input is directed by the foreground window. Never activate a window on behalf of a run.
use super::timer::{Timer, ticks};
use std::{io::Result, mem::size_of, ptr::null_mut, sync::atomic::Ordering::SeqCst};
use typerelay::{
    invalid,
    pacing::{Control, submitted},
    protocol::ALPHABET,
    text::{SHIFTED, US_CODES},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    System::Threading::GetCurrentProcessId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

// Scan codes describe physical keys. The local input language does not
// determine which layout or IME the remote desktop will use.
static SCAN_KEYS: [(u16, bool); 128] = {
    let mut keys = [(0, false); 128];
    let mut i = 0;
    while i < ALPHABET.len() {
        keys[ALPHABET[i] as usize] = (US_CODES[i] as u16, false);
        keys[SHIFTED[i] as usize] = (US_CODES[i] as u16, true);
        i += 1;
    }
    keys[b' ' as usize] = (0x39, false);
    keys
};

fn down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key as i32) < 0 }
}
pub fn modifiers() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(down)
}
pub fn starting_keys() -> bool {
    modifiers() || down(b'V' as u16) || down(VK_LBUTTON)
}
pub fn cancelled(c: &Control) -> Result<()> {
    if down(VK_ESCAPE) {
        c.stopped.store(true, SeqCst)
    }
    c.check(true).map(|_| ())
}
pub struct Target {
    hwnd: HWND,
    focus: HWND,
    thread: u32,
    pid: u32,
    scan: bool,
}
// GetForegroundWindow alone can still report the previous top-level window
// during activation. Check the input queue and the focused control as well.
fn focused_control(hwnd: HWND, thread: u32) -> Option<HWND> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as _,
        ..Default::default()
    };
    let ok = unsafe { GetGUIThreadInfo(thread, &mut info) };
    (ok != 0
        && info.hwndActive == hwnd
        && !info.hwndFocus.is_null()
        && info.hwndMenuOwner.is_null())
    .then_some(info.hwndFocus)
}
impl Target {
    pub fn capture(scan: bool) -> Result<Self> {
        let mut pid = 0;
        let hwnd = unsafe { GetForegroundWindow() };
        let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if hwnd.is_null() || thread == 0 || pid == unsafe { GetCurrentProcessId() } {
            return Err(invalid("没有可用的外部目标，请在倒计时期间选中接收窗口"));
        }
        Ok(Self {
            hwnd,
            focus: focused_control(hwnd, thread)
                .ok_or_else(|| invalid("请在倒计时内选中接收区或文本框"))?,
            thread,
            pid,
            scan,
        })
    }
    /// Never rebind to whichever application happens to be in front after a pause.
    pub fn focused(&self, c: &Control) -> Result<bool> {
        cancelled(c)?;
        let mut pid = 0;
        unsafe {
            // The thread id captured at startup is nonzero. An invalid HWND
            // returns zero here, so a separate IsWindow probe adds no evidence.
            if GetWindowThreadProcessId(self.hwnd, &mut pid) != self.thread || pid != self.pid {
                return Err(invalid("原目标已关闭，已停止"));
            }
            // A mouse-down or an Alt+Tab can precede the activation change.
            // Keep the non-activating controller usable while the target has focus.
            if down(VK_LBUTTON) || down(VK_RBUTTON) {
                let mut pt = POINT::default();
                let mut owner = 0;
                if GetCursorPos(&mut pt) == 0 {
                    return Ok(false);
                }
                GetWindowThreadProcessId(WindowFromPoint(pt), &mut owner);
                if owner != GetCurrentProcessId() {
                    return Ok(false);
                }
            }
            let focused = IsIconic(self.hwnd) == 0
                && ![VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
                    .into_iter()
                    .any(down)
                && focused_control(self.hwnd, self.thread) == Some(self.focus)
                && GetForegroundWindow() == self.hwnd
                && focused_control(self.hwnd, 0) == Some(self.focus);
            // Both GUI queues must report the original live control. Probe
            // a missing child only to distinguish a pause from a closed target.
            if !focused && self.focus != self.hwnd && IsWindow(self.focus) == 0 {
                return Err(invalid("原目标已关闭，已停止"));
            }
            Ok(focused)
        }
    }
    // A thread in the middle of activating another window can still report the
    // old focus until it pumps messages. Synchronize before each input unit, then
    // re-read focus. WM_NULL carries no data and never performs the input itself.
    fn synchronize(&self, c: &Control) -> Result<()> {
        cancelled(c)?;
        let ok = unsafe {
            SendMessageTimeoutW(
                self.hwnd,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                150,
                null_mut(),
            )
        };
        if ok == 0 {
            c.paused.store(true, SeqCst);
        }
        if c.paused.load(SeqCst) {
            return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
        }
        Ok(())
    }
    pub fn check(&self, c: &Control) -> Result<()> {
        if self.scan {
            // Refresh this thread's keyboard state before reading toggle bits.
            let mut msg = MSG::default();
            unsafe {
                PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
            }
            if down(VK_CAPITAL) || unsafe { GetKeyState(VK_CAPITAL as i32) } & 1 != 0 {
                return Err(invalid("请关闭 Caps Lock 后核对进度"));
            }
        }
        // Check *after* refreshing the message queue, immediately before
        // committing input. Do not retry a character that's already committed.
        if !self.focused(c)? || c.paused.load(SeqCst) {
            c.paused.store(true, SeqCst);
            return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
        }
        Ok(())
    }
}
fn event(code: u16, flags: u32) -> INPUT {
    let mut input = INPUT {
        r#type: INPUT_KEYBOARD,
        ..Default::default()
    };
    input.Anonymous.ki = KEYBDINPUT {
        wScan: code,
        dwFlags: flags,
        ..Default::default()
    };
    input
}
fn submit(events: &[INPUT]) -> usize {
    // SAFETY: the immutable backing array covers exactly the reported event count.
    unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<INPUT>() as i32,
        ) as usize
    }
}
fn failed() -> std::io::Error {
    invalid("按键仅部分提交或被系统拒绝，请核对权限和接收进度")
}

pub struct Keyboard {
    pub target: Target,
    pairs: [INPUT; 128],
}
impl Keyboard {
    pub fn new(scan: bool) -> Result<Self> {
        Ok(Self {
            target: Target::capture(scan)?,
            pairs: std::array::from_fn(|i| {
                event(
                    0,
                    KEYEVENTF_SCANCODE | if i % 2 == 1 { KEYEVENTF_KEYUP } else { 0 },
                )
            }),
        })
    }
    pub fn batch(&mut self, bytes: &[u8], c: &Control, position: &mut usize) -> Result<()> {
        for (&b, pair) in bytes.iter().zip(self.pairs.as_chunks_mut::<2>().0) {
            let (code, shift) = SCAN_KEYS[b as usize];
            if code == 0 || shift {
                return Err(invalid("无效的批量扫描码"));
            }
            pair[0].Anonymous.ki.wScan = code;
            pair[1].Anonymous.ki.wScan = code;
        }
        self.target.synchronize(c)?;
        if down(VK_SHIFT) {
            return Err(invalid("检测到 Shift，请核对进度"));
        }
        self.target.check(c)?;
        let sent = submit(&self.pairs[..bytes.len() * 2]);
        let (done, release) = submitted(bytes.len(), sent);
        *position += done;
        if let Some(index) = release {
            submit(&self.pairs[index..=index]);
        }
        if done != bytes.len() {
            return Err(failed());
        }
        Ok(())
    }

    /// Dedicated End (E0 4F), separate from the Base47 payload and keypad 1.
    pub fn end_packet(&self, c: &Control) -> Result<()> {
        self.target.synchronize(c)?;
        if down(VK_SHIFT) {
            return Err(invalid("检测到 Shift，已跳过结束键"));
        }
        self.target.check(c)?;
        pair(0x4f, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY)
    }

    pub fn character(
        &self,
        ch: char,
        shift_enter: bool,
        shift_ticks: i64,
        timer: &Timer,
        c: &Control,
    ) -> Result<bool> {
        self.target.synchronize(c)?;
        if down(VK_SHIFT) {
            return Err(invalid("检测到 Shift，请核对进度"));
        }
        let (code, shift) = match ch {
            '\n' => (0x1c, shift_enter),
            '\t' => (0x0f, false),
            ' '..='~' if self.target.scan => SCAN_KEYS[ch as usize],
            _ => {
                for (i, &unit) in ch.encode_utf16(&mut [0; 2]).iter().enumerate() {
                    if let Err(e) = self.target.check(c) {
                        return Err(if i == 0 {
                            e
                        } else {
                            invalid("Unicode 字符只发送了一部分，请核对")
                        });
                    }
                    pair(unit, KEYEVENTF_UNICODE)?;
                }
                return Ok(self.target.scan);
            }
        };
        if code == 0 {
            return Err(invalid("没有对应扫描码"));
        }
        let wait = || -> Result<()> {
            let due = ticks() + shift_ticks;
            loop {
                self.target.check(c)?;
                let left = due - ticks();
                if left <= 0 || timer.short_guard(due) {
                    return Ok(());
                }
                timer.wait(left);
            }
        };
        let modifier = if shift {
            self.target.check(c)?;
            Some(Held::press(0x2a)?)
        } else {
            None
        };
        if shift && shift_ticks != 0 {
            wait()?
        }
        self.target.check(c)?;
        pair(code, KEYEVENTF_SCANCODE)?;
        if let Some(shift) = modifier {
            if shift_ticks != 0 {
                // The key is committed. Losing focus here must not duplicate it.
                if let Err(e) = wait()
                    && e.kind() != std::io::ErrorKind::WouldBlock
                {
                    return Err(e);
                }
            }
            shift.release()?;
        }
        Ok(false)
    }
}

fn pair(code: u16, flags: u32) -> Result<()> {
    let events = [event(code, flags), event(code, flags | KEYEVENTF_KEYUP)];
    match submit(&events) {
        2 => Ok(()),
        n => {
            if n == 1 {
                submit(&events[1..]);
            }
            Err(failed())
        }
    }
}

/// Own only successful downs. Early returns also release a modifier or held scan.
struct Held(u16);
impl Held {
    fn press(code: u16) -> Result<Self> {
        if submit(&[event(code, KEYEVENTF_SCANCODE)]) != 1 {
            return Err(failed());
        }
        Ok(Self(code))
    }
    fn release(mut self) -> Result<()> {
        if submit(&[event(self.0, KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP)]) != 1 {
            return Err(failed());
        }
        self.0 = 0;
        Ok(())
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        if self.0 != 0 {
            submit(&[event(self.0, KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP)]);
        }
    }
}
