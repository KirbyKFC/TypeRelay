//! Independent, non-activating tool window. Only the drag handle captures the mouse.
//! Win32 may dispatch nested messages during moves, so never hold VIEW over those calls.
use super::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;

#[derive(PartialEq, Default, Clone)]
pub struct View {
    pub text: String,
    pub live: bool,
    pub finished: bool,
    pub waiting: bool,
    pub paused: bool,
    pub focused: bool,
    pub pins: Option<Vec<(i32, String)>>,
}
#[derive(Default)]
struct State {
    view: View,
    drag: Option<(i32, i32)>,
    down: Option<(&'static str, i32)>,
    anchor: Option<(i32, i32)>,
}
thread_local! {static VIEW:RefCell<State>=RefCell::default();}
struct Button<'a> {
    x: i32,
    y: i32,
    w: i32,
    label: &'a str,
    op: &'static str,
    id: i32,
}
impl View {
    fn size(&self) -> (i32, i32) {
        if self.live {
            (548, 88)
        } else {
            (
                206,
                46 + self
                    .pins
                    .as_ref()
                    .map_or(0, |p| (p.len().max(1) * 36) as i32),
            )
        }
    }
    fn buttons(&self) -> Vec<Button<'_>> {
        let mut buttons = vec![
            Button {
                x: 4,
                y: 6,
                w: 30,
                label: "",
                op: "drag",
                id: 0,
            },
            Button {
                x: 38,
                y: 6,
                w: 76,
                label: "主窗口",
                op: "restore",
                id: 0,
            },
        ];
        if self.live {
            if self.finished {
                buttons.push(Button {
                    x: 456,
                    y: 6,
                    w: 84,
                    label: "收起",
                    op: "dismiss",
                    id: 0,
                });
                return buttons;
            }
            let label = if self.waiting {
                "倒计时"
            } else if !self.paused {
                "暂停"
            } else if self.focused {
                "继续"
            } else {
                "等待原窗口"
            };
            for (x, w, label, op) in [
                (122, 118, label, "pause"),
                (248, 96, "减速 ÷2", "slow"),
                (352, 96, "加速 ×2", "fast"),
                (456, 84, "停止", "stop"),
            ] {
                buttons.push(Button {
                    x,
                    y: 6,
                    w,
                    label,
                    op,
                    id: 0,
                })
            }
        } else {
            buttons.push(Button {
                x: 122,
                y: 6,
                w: 76,
                label: "常用语",
                op: "pins",
                id: 0,
            });
            if let Some(pins) = &self.pins {
                if pins.is_empty() {
                    buttons.push(Button {
                        x: 8,
                        y: 44,
                        w: 190,
                        label: "去添加星标常用语",
                        op: "phrases",
                        id: 0,
                    });
                }
                for (i, (id, name)) in pins.iter().enumerate() {
                    buttons.push(Button {
                        x: 8,
                        y: 44 + i as i32 * 36,
                        w: 190,
                        label: name,
                        op: "resend",
                        id: *id,
                    });
                }
            }
        }
        buttons
    }
}
fn scale(h: HWND) -> i32 {
    unsafe { GetDpiForWindow(h).max(96) as i32 }
}
fn hit(h: HWND, l: isize) -> Option<(&'static str, i32)> {
    let dpi = scale(h);
    let x = l as i16 as i32 * 96 / dpi;
    let y = (l >> 16) as i16 as i32 * 96 / dpi;
    VIEW.with_borrow(|s| {
        s.view
            .buttons()
            .iter()
            .find(|b| (b.x..b.x + b.w).contains(&x) && (b.y..b.y + 34).contains(&y))
            .map(|b| (b.op, b.id))
    })
}
fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        GetCursorPos(&mut p);
    }
    p
}
fn bounds(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        GetWindowRect(h, &mut r);
    }
    r
}
fn position(h: HWND) {
    let ((width, height), anchor) = VIEW.with_borrow(|s| (s.view.size(), s.anchor));
    let px = |v| v * scale(h) / 96;
    let (w, b) = (px(width), px(height));
    let (ax, ay) = anchor.unwrap_or((0, 0));
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: ax, y: ay }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let area = info.rcWork;
        let gap = px(12);
        let left = anchor.is_some() && ax < (area.left + area.right) / 2;
        let x = if left {
            area.left + gap
        } else {
            area.right - w - gap
        };
        let y = if anchor.is_none() {
            area.top + px(96)
        } else {
            ay
        };
        let y = y.min(area.bottom - b - gap).max(area.top + gap);
        SetWindowPos(h, HWND_TOPMOST, x, y, w, b, SWP_NOACTIVATE);
    }
}
pub fn remember(ini: &mut Ini) {
    if let Some((x, y)) = VIEW.with_borrow(|s| s.anchor) {
        ini.set("window", "floatX", x);
        ini.set("window", "floatY", y);
    }
}
pub fn update(h: HWND, view: View, visible: bool) {
    let changed = VIEW.with_borrow_mut(|s| {
        if s.view == view {
            return false;
        }
        s.view = view;
        true
    });
    unsafe {
        let shown = IsWindowVisible(h) != 0;
        if !visible {
            if shown {
                ShowWindow(h, SW_HIDE);
            }
            return;
        }
        if (changed || !shown) && VIEW.with_borrow(|s| s.drag.is_none()) {
            let size = VIEW.with_borrow(|s| s.view.size());
            let r = bounds(h);
            if !shown
                || r.right - r.left != size.0 * scale(h) / 96
                || r.bottom - r.top != size.1 * scale(h) / 96
            {
                position(h);
            }
            if !shown {
                ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            InvalidateRect(h, null(), 0);
        }
    }
}
fn paint(h: HWND) {
    let view = VIEW.with_borrow(|s| s.view.clone());
    let dpi = scale(h);
    let px = |v| v * dpi / 96;
    let (w, b) = view.size();
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(h, &mut ps);
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, px(w), px(b));
        let prev = SelectObject(mem, bmp);
        let font = CreateFontW(
            -px(14),
            0,
            0,
            0,
            FW_MEDIUM as _,
            0,
            0,
            0,
            DEFAULT_CHARSET as _,
            0,
            0,
            CLEARTYPE_QUALITY as _,
            0,
            w!("Microsoft YaHei UI"),
        );
        let old = SelectObject(mem, font);
        SetBkMode(mem, TRANSPARENT as _);
        let fill = |x, y, w, b, c| {
            let r = RECT {
                left: px(x),
                top: px(y),
                right: px(x + w),
                bottom: px(y + b),
            };
            let brush = CreateSolidBrush(c);
            FillRect(mem, &r, brush);
            DeleteObject(brush);
            r
        };
        let label = |s: &str, mut rect: RECT, c, align| {
            SetTextColor(mem, c);
            DrawTextW(
                mem,
                wide(s).as_ptr(),
                -1,
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
            );
        };
        fill(0, 0, w, b, 0x392619);
        for key in view.buttons() {
            if key.op == "drag" {
                for x in [13, 20] {
                    for y in [15, 22, 29] {
                        fill(x, y, 3, 3, 0xe1c6b5);
                    }
                }
                continue;
            }
            let bg = match key.op {
                "restore" => 0xd95427,
                "stop" => 0x473483,
                "pause" if view.paused => 0x135784,
                _ => 0x5d422e,
            };
            let r = fill(key.x, key.y, key.w, 34, bg);
            label(key.label, r, 0xffffff, DT_CENTER);
        }
        if view.live {
            let r = fill(12, 44, w - 24, 38, 0x392619);
            label(
                &view.text,
                r,
                if view.paused { 0x86daff } else { 0xffe4cf },
                DT_LEFT,
            );
        }
        BitBlt(dc, 0, 0, px(w), px(b), mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        SelectObject(mem, prev);
        DeleteObject(font);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(h, &ps);
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
        WM_PAINT => paint(h),
        WM_LBUTTONDOWN => {
            let button = hit(h, l);
            let p = cursor();
            let r = bounds(h);
            VIEW.with_borrow_mut(|s| {
                s.down = button;
                if button == Some(("drag", 0)) {
                    s.drag = Some((p.x - r.left, p.y - r.top));
                }
            });
            unsafe {
                SetCapture(h);
            }
        }
        WM_MOUSEMOVE => {
            if let Some((x, y)) = VIEW.with_borrow(|s| s.drag) {
                let p = cursor();
                unsafe {
                    SetWindowPos(
                        h,
                        HWND_TOPMOST,
                        p.x - x,
                        p.y - y,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOSIZE,
                    );
                }
            }
        }
        WM_LBUTTONUP => {
            let (down, drag) = VIEW.with_borrow_mut(|s| (s.down.take(), s.drag.take()));
            unsafe {
                ReleaseCapture();
            }
            if let Some((_, dy)) = drag {
                let p = cursor();
                VIEW.with_borrow_mut(|s| s.anchor = Some((p.x, p.y - dy)));
                position(h);
            } else if let Some((op, id)) = down
                && hit(h, l) == down
            {
                action(op, id)
            }
        }
        WM_CAPTURECHANGED => VIEW.with_borrow_mut(|s| {
            s.down = None;
            s.drag = None
        }),
        WM_DISPLAYCHANGE | WM_DPICHANGED => action("position", 0),
        WM_HOTKEY => action(if w == 1 { "clip" } else { "stop" }, 0),
        WM_CLOSE | WAKE => action("restore", 0),
        TRAY => match l as u32 {
            WM_LBUTTONDBLCLK => action("restore", 0),
            WM_RBUTTONUP => action("menu", 0),
            _ => {}
        },
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}

pub fn menu(h: HWND) {
    unsafe {
        let m = CreatePopupMenu();
        for (i, s) in ["显示主窗口", "暂停 / 继续", "停止", "退出"]
            .iter()
            .enumerate()
        {
            AppendMenuW(m, MF_STRING, i + 1, wide(s).as_ptr());
        }
        let p = cursor();
        let op = TrackPopupMenu(m, TPM_RIGHTBUTTON | TPM_RETURNCMD, p.x, p.y, 0, h, null());
        DestroyMenu(m);
        if (1..=4).contains(&op) {
            action(["restore", "pause", "stop", "exit"][op as usize - 1], 0);
        }
    }
}
pub struct Panel {
    pub hwnd: HWND,
    pub tray: bool,
    pub hotkey: bool,
}
impl Panel {
    pub fn create(ini: &Ini) -> Result<Self> {
        let pos = |key| ini.get("window", key).and_then(|s| s.parse::<i32>().ok());
        VIEW.with_borrow_mut(|s| s.anchor = pos("floatX").zip(pos("floatY")));
        unsafe {
            let instance = GetModuleHandleW(null());
            let icon = LoadIconW(instance, APP_ICON);
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                lpszClassName: PANEL_CLASS,
                hIcon: icon,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                PANEL_CLASS,
                TITLE,
                WS_POPUP,
                0,
                0,
                206,
                46,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as _,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                hIcon: icon,
                uCallbackMessage: TRAY,
                ..Default::default()
            };
            let tip = wide("TypeRelay · 双击恢复主窗口");
            data.szTip[..tip.len()].copy_from_slice(&tip);
            let tray = Shell_NotifyIconW(NIM_ADD, &data) != 0;
            let hotkey =
                RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'V' as u32) != 0;
            Ok(Self { hwnd, tray, hotkey })
        }
    }
    pub fn reposition(&self) {
        position(self.hwnd)
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        unsafe {
            UnregisterHotKey(self.hwnd, 1);
            UnregisterHotKey(self.hwnd, 2);
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as _,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            Shell_NotifyIconW(NIM_DELETE, &data);
            DestroyWindow(self.hwnd);
        }
    }
}
