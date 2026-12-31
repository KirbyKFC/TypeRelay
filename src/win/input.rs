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
    Foundation::HWND,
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
    thread: u32,
    pid: u32,
    scan: bool,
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
            thread,
            pid,
            scan,
        })
    }
    pub fn check(&self, c: &Control) -> Result<()> {
        cancelled(c)?;
        let mut pid = 0;
        let focused = unsafe {
            GetForegroundWindow() == self.hwnd
                && IsWindow(self.hwnd) != 0
                && GetWindowThreadProcessId(self.hwnd, &mut pid) == self.thread
                && pid == self.pid
        };
        c.check(focused)?;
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
        self.target.check(c)?;
        if modifiers() {
            return Err(invalid("检测到修饰键，请核对进度"));
        }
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
        self.target.check(c)?;
        if modifiers() {
            return Err(invalid("检测到修饰键，已跳过结束键"));
        }
        pair(0x4f, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY)
    }

    pub fn character(
        &self,
        ch: char,
        shift_enter: bool,
        hold: u32,
        timer: &Timer,
        c: &Control,
    ) -> Result<bool> {
        self.target.check(c)?;
        if modifiers() {
            return Err(invalid("检测到修饰键，请核对进度"));
        }
        let (code, shift) = match ch {
            '\n' => (0x1c, shift_enter),
            '\t' => (0x0f, false),
            ' '..='~' if self.target.scan => SCAN_KEYS[ch as usize],
            _ => {
                for &unit in ch.encode_utf16(&mut [0; 2]).iter() {
                    self.target.check(c)?;
                    pair(unit, KEYEVENTF_UNICODE)?;
                }
                return Ok(self.target.scan);
            }
        };
        if code == 0 {
            return Err(invalid("没有对应扫描码"));
        }
        let wait = || -> Result<()> {
            let due = ticks() + hold as i64 * timer.freq / 1000;
            loop {
                self.target.check(c)?;
                let left = due - ticks();
                if left <= 0 {
                    return Ok(());
                }
                timer.wait(left);
            }
        };
        let modifier = if shift {
            Some(Held::press(0x2a)?)
        } else {
            None
        };
        if shift && hold != 0 {
            wait()?
        }
        self.target.check(c)?;
        if hold == 0 {
            pair(code, KEYEVENTF_SCANCODE)?
        } else {
            let key = Held::press(code)?;
            wait()?;
            key.release()?;
        }
        if let Some(shift) = modifier {
            if hold != 0 {
                wait()?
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
