use super::*;
use std::{ffi::OsString, os::windows::ffi::OsStringExt};
use typerelay::{
    pacing::auto_timing,
    settings::{Delay, TimerMode},
};
use windows_sys::Win32::{
    System::{
        DataExchange::*,
        Memory::*,
        SystemServices::{SS_CENTER, SS_CENTERIMAGE, SS_NOPREFIX, SS_NOTIFY, SS_SUNKEN},
    },
    UI::Controls::{Dialogs::*, EM_SETLIMITTEXT},
};

pub const CLIP: i32 = 101;
pub const OPEN: i32 = 102;
pub const CLEAR: i32 = 103;
pub const CLIP_RUN: i32 = 104;
pub const EDIT: i32 = 105;
pub const COUNT: i32 = 106;
pub const START: i32 = 107;
pub const FILE: i32 = 108;
pub const RESUME: i32 = 109;
pub const ENTRY: i32 = 110;
pub const FRAMES: i32 = 111;
pub const BATCH: i32 = 112;
pub const RATE: i32 = 113;
pub const DELAY: i32 = 114;
pub const HOLD: i32 = 115;
pub const COUNTDOWN: i32 = 116;
pub const MODE: i32 = 117;
pub const NEWLINE: i32 = 118;
pub const ENCODING: i32 = 119;
pub const SPACES: i32 = 120;
pub const HIDE: i32 = 121;
pub const TOP: i32 = 122;
pub const CONFIRM: i32 = 123;
pub const LIMIT: i32 = 124;
pub const STATUS: i32 = 125;
pub const PAUSE: i32 = 126;
pub const SLOW: i32 = 127;
pub const FAST: i32 = 128;
pub const STOP: i32 = 129;
pub const PROGRESS: i32 = 130;
pub const EXIT: i32 = 131;
pub const RESTORE: i32 = 132;
pub const CLOSE_PANEL: i32 = 133;
pub const ENTRY_HINT: i32 = 134;
pub const COMPRESS: i32 = 135;
pub const RESUME_TEXT: i32 = 136;
pub const SEND_RECEIVER: i32 = 137;
pub const ADVANCED: i32 = 138;
pub const TIMING_HINT: i32 = 139;
const AUTO: i32 = 140;
const TIMER: i32 = 141;
const DEFAULTS: i32 = 142;
const PERIOD: i32 = 143;
const GUARD: i32 = 144;
const HELP: i32 = 145;

pub fn choose_text(parent: HWND, total: usize, remaining: usize) -> TextChoice {
    use windows_sys::Win32::UI::Controls::{
        TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_WARNING_ICON,
        TDF_ALLOW_DIALOG_CANCELLATION, TaskDialogIndirect,
    };
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: IDCONTINUE,
            pszButtonText: w!("使用Unicode方式输入"),
        },
        TASKDIALOG_BUTTON {
            nButtonID: IDIGNORE,
            pszButtonText: w!("忽略特殊字符并输入"),
        },
        TASKDIALOG_BUTTON {
            nButtonID: IDCANCEL,
            pszButtonText: w!("关闭"),
        },
    ];
    let body = wide(&format!(
        "共 {total} 个字符，忽略特殊字符后剩余 {remaining} 个。\n\nUnicode 输入在远程桌面可能丢字。建议关闭后改用“压缩发送文本”。原文会保留。"
    ));
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: parent,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: TITLE,
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_WARNING_ICON,
        },
        pszMainInstruction: w!("美式键盘扫描码无法输入部分字符"),
        pszContent: body.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDCANCEL,
        cxWidth: 340,
        ..Default::default()
    };
    let mut choice = IDCANCEL;
    // All text and button storage lives until the modal dialog returns.
    let hr = unsafe { TaskDialogIndirect(&config, &mut choice, null_mut(), null_mut()) };
    if hr < 0 {
        let fallback = wide(&format!(
            "共 {total} 个字符，忽略特殊字符后剩余 {remaining} 个。\n\n是：使用Unicode方式输入\n否：忽略特殊字符并输入\n取消：关闭并保留原文，推荐改用压缩发送文本。"
        ));
        choice = unsafe {
            MessageBoxW(
                parent,
                fallback.as_ptr(),
                TITLE,
                MB_YESNOCANCEL | MB_ICONWARNING | MB_DEFBUTTON3,
            )
        };
    }
    match choice {
        IDCONTINUE | IDYES => TextChoice::Unicode,
        IDIGNORE | IDNO => TextChoice::Skip,
        _ => TextChoice::Cancel,
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn child(parent: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(parent, id) }
}
pub fn send(h: HWND, message: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, message, w, l) }
}
pub fn get(h: HWND) -> String {
    let mut buf = vec![0; unsafe { GetWindowTextLengthW(h) } as usize + 1];
    let len = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..len as usize])
}
pub fn set(h: HWND, s: &str) {
    unsafe {
        SetWindowTextW(h, wide(s).as_ptr());
    }
}
pub fn checked(h: HWND) -> bool {
    send(h, BM_GETCHECK, 0, 0) == 1
}
pub fn topmost(h: HWND, on: bool) {
    unsafe {
        SetWindowPos(
            h,
            if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
        );
    }
}
pub fn clipboard(h: HWND) -> Result<String> {
    // CF_UNICODETEXT. Copy within the advertised buffer and unlock before closing.
    unsafe {
        if OpenClipboard(h) == 0 {
            return Err(invalid("剪贴板正忙"));
        }
        let data = GetClipboardData(13);
        let p = GlobalLock(data) as *const u16;
        let mut value = String::new();
        if !p.is_null() {
            let slice = std::slice::from_raw_parts(p, GlobalSize(data) / 2);
            if let Some(n) = slice.iter().position(|&x| x == 0) {
                value = String::from_utf16_lossy(&slice[..n]);
            }
            GlobalUnlock(data);
        }
        CloseClipboard();
        if value.is_empty() {
            Err(invalid("剪贴板里没有可用文本"))
        } else {
            Ok(value)
        }
    }
}
pub fn choose(h: HWND, dir: &str, title: &str) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let dir = wide(dir);
    let title = wide(title);
    let mut choice = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: h,
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        lpstrTitle: title.as_ptr(),
        lpstrInitialDir: dir.as_ptr(),
        lpstrFilter: w!("所有文件\0*.*\0"),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut choice) } == 0 {
        return None;
    }
    Some(OsString::from_wide(&buf[..buf.iter().position(|&c| c == 0)?]).into())
}
pub fn drop_path(drop: HDROP) -> PathBuf {
    let mut buf = vec![0u16; 32768];
    let n = unsafe { DragQueryFileW(drop, 0, buf.as_mut_ptr(), buf.len() as u32) };
    unsafe {
        DragFinish(drop);
    }
    OsString::from_wide(&buf[..n as usize]).into()
}

struct Layout {
    parent: HWND,
    font: HFONT,
}
impl Layout {
    fn add(&self, id: i32, kind: &str, label: &str, style: u32, rect: [i32; 4]) -> HWND {
        let [x, y, width, height] = rect;
        let ext = if kind == "EDIT" { WS_EX_CLIENTEDGE } else { 0 };
        let tab = if kind == "STATIC" { 0 } else { WS_TABSTOP };
        unsafe {
            let h = CreateWindowExW(
                ext,
                wide(kind).as_ptr(),
                wide(label).as_ptr(),
                WS_CHILD | WS_VISIBLE | style | tab,
                x,
                y,
                width,
                height,
                self.parent,
                id as HMENU,
                GetModuleHandleW(null()),
                null(),
            );
            send(h, WM_SETFONT, self.font as usize, 1);
            h
        }
    }
    fn label(&self, s: &str, x: i32, y: i32, w: i32) {
        self.add(0, "STATIC", s, SS_NOPREFIX, [x, y, w, 22]);
    }
    fn button(&self, id: i32, s: &str, x: i32, y: i32, w: i32) {
        self.add(id, "BUTTON", s, 0, [x, y, w, 32]);
    }
    fn check(&self, id: i32, s: &str, on: bool, x: i32, y: i32, w: i32) {
        let h = self.add(id, "BUTTON", s, BS_AUTOCHECKBOX as u32, [x, y, w, 24]);
        send(h, BM_SETCHECK, on as usize, 0);
    }
    fn number(&self, id: i32, n: u32, x: i32, y: i32, w: i32) {
        let h = self.add(
            id,
            "EDIT",
            &n.to_string(),
            (ES_NUMBER | ES_CENTER) as u32,
            [x, y, w, 25],
        );
        send(h, EM_SETLIMITTEXT, 7, 0);
    }
    fn combo(&self, id: i32, items: &[&str], index: usize, x: i32, y: i32, w: i32) {
        let h = self.add(id, "COMBOBOX", "", CBS_DROPDOWNLIST as u32, [x, y, w, 160]);
        for s in items {
            send(h, CB_ADDSTRING, 0, wide(s).as_ptr() as isize);
        }
        send(h, CB_SETCURSEL, index, 0);
    }
}
pub fn layout(main: HWND, panel: HWND, cfg: &Settings, font: HFONT) {
    let l = Layout { parent: main, font };
    l.button(CLIP, "读取剪贴板", 18, 14, 112);
    l.button(CLIP_RUN, "读取并发送", 138, 14, 117);
    l.button(OPEN, "打开文本文件", 263, 14, 128);
    l.button(CLEAR, "清空", 399, 14, 68);
    l.label("文件编码", 485, 21, 75);
    l.combo(ENCODING, &text::ENCODINGS, cfg.encoding, 560, 17, 90);
    l.check(TOP, "窗口置顶", cfg.top, 670, 18, 105);
    let edit = l.add(
        EDIT,
        "EDIT",
        "",
        WS_VSCROLL
            | WS_HSCROLL
            | (ES_MULTILINE | ES_WANTRETURN | ES_AUTOHSCROLL | ES_AUTOVSCROLL) as u32,
        [18, 56, 744, 155],
    );
    send(edit, EM_SETLIMITTEXT, 0x7ffffffe, 0);
    send(edit, 0x150a, 7, 7);
    send(edit, 0x150c, 1, 0);
    l.add(COUNT, "STATIC", "0 个字符 · 0 行", 0, [19, 219, 240, 23]);
    l.label("可拖入文本文件。仅向已授权的目标发送。", 262, 219, 338);
    l.button(SEND_RECEIVER, "发送接收页源码", 606, 214, 156);
    l.add(
        0,
        "BUTTON",
        "  网页传输  ·  Base47 v1  ",
        BS_GROUPBOX as u32,
        [18, 248, 744, 108],
    );
    l.button(FILE, "选择文件并发送", 32, 273, 166);
    l.button(COMPRESS, "压缩发送文本", 208, 273, 148);
    l.check(FRAMES, "分块校验", cfg.frames, 368, 277, 106);
    l.add(ENTRY_HINT, "STATIC", "", 0, [478, 279, 272, 23]);
    l.button(RESUME, "续传文件", 32, 312, 166);
    l.button(RESUME_TEXT, "续传压缩文本", 208, 312, 148);
    let entry = l.add(
        ENTRY,
        "EDIT",
        "",
        ES_AUTOHSCROLL as u32,
        [368, 315, 378, 26],
    );
    send(entry, EM_SETLIMITTEXT, 8000000, 0);
    l.label("输入方式", 20, 372, 74);
    l.combo(MODE, &text::MODES, usize::from(!cfg.scan), 95, 369, 183);
    l.label("换行", 300, 372, 41);
    l.combo(NEWLINE, &text::LINES, cfg.newline, 345, 369, 142);
    l.check(SPACES, "Tab 转 4 空格", cfg.spaces, 515, 368, 138);
    l.check(HIDE, "发送时隐藏", cfg.hide, 650, 368, 118);
    l.label("速度 (字/秒)", 20, 411, 98);
    l.number(RATE, cfg.rate, 119, 408, 75);
    l.label("0 为全速，最高 10000", 206, 411, 194);
    l.label("倒计时 (秒)", 438, 411, 92);
    l.number(COUNTDOWN, cfg.countdown, 535, 408, 55);
    l.button(ADVANCED, "高级设置", 628, 404, 134);
    l.add(TIMING_HINT, "STATIC", "", SS_NOPREFIX, [20, 451, 396, 23]);
    l.check(CONFIRM, "普通文本超过", cfg.confirm, 438, 447, 136);
    l.number(LIMIT, cfg.threshold, 574, 448, 88);
    l.label("字需确认", 680, 451, 80);
    l.label(
        "扫描码建议用英文半角和美式键位，请关闭 Caps Lock。Ctrl+Alt+V 读取并发送，Esc 停止。",
        20,
        493,
        743,
    );
    l.add(STATUS, "STATIC", "就绪", SS_NOPREFIX, [20, 529, 744, 45]);
    l.button(START, "开始输入文本", 18, 582, 155);
    l.button(STOP, "停止 (Esc)", 183, 582, 108);
    l.button(EXIT, "退出", 664, 582, 98);
    l.label("关闭窗口可最小化到托盘", 361, 590, 236);
    let p = Layout {
        parent: panel,
        font,
    };
    p.add(PROGRESS, "STATIC", "", SS_NOPREFIX, [12, 9, 714, 40]);
    for (id, s, x, w) in [
        (PAUSE, "暂停", 12, 170),
        (SLOW, "减速 ÷2", 192, 118),
        (FAST, "加速 ×2", 320, 118),
        (STOP, "停止 (Esc)", 448, 130),
        (CLOSE_PANEL, "收起", 588, 130),
    ] {
        // Static notifications are clickable without moving keyboard focus to the panel.
        p.add(
            id,
            "STATIC",
            s,
            SS_CENTER | SS_CENTERIMAGE | SS_NOTIFY | SS_SUNKEN,
            [x, 52, w, 31],
        );
    }
    topmost(main, cfg.top);
}

// Build the modal dialog with the same font and pixel units as the main window.
// The empty menu, window class and title follow the header in memory.
#[repr(C, align(4))]
struct DialogTemplate {
    header: DLGTEMPLATE,
    empty: [u16; 3],
}

pub fn advanced(parent: HWND, draft: &mut Settings) -> Result<bool> {
    let template = DialogTemplate {
        header: DLGTEMPLATE {
            style: WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME as u32,
            ..Default::default()
        },
        empty: [0; 3],
    };
    // DialogBox is synchronous. Only this dialog accesses the draft until it closes.
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            &template.header,
            parent,
            Some(advanced_proc),
            draft as *mut Settings as isize,
        )
    };
    match result {
        -1 => Err(std::io::Error::last_os_error()),
        _ => Ok(result == IDOK as isize),
    }
}

fn delay_mode(h: HWND) {
    let auto = checked(child(h, AUTO));
    for (id, visible) in [(DELAY, !auto), (HOLD, !auto), (PERIOD, auto), (GUARD, auto)] {
        unsafe {
            ShowWindow(child(h, id), if visible { SW_SHOW } else { SW_HIDE });
        }
    }
    set(
        child(h, HELP),
        if auto {
            "两次按键的目标间隔已包含 Shift 按下后和松开前的等待时间。"
        } else {
            "松键后 0–1000 ms，Shift 前后各 0–500 ms，最多 4 位小数。"
        },
    );
}

fn advanced_layout(h: HWND, cfg: &Settings) {
    let parent = unsafe { GetParent(h) };
    let font = send(child(parent, RATE), WM_GETFONT, 0, 0) as HFONT;
    let l = Layout { parent: h, font };
    set(h, "TypeRelay · 高级设置");
    unsafe {
        let mut owner = RECT::default();
        GetWindowRect(parent, &mut owner);
        let mut rect = RECT {
            right: 540,
            bottom: 335,
            ..Default::default()
        };
        AdjustWindowRectEx(
            &mut rect,
            GetWindowLongW(h, GWL_STYLE) as u32,
            0,
            GetWindowLongW(h, GWL_EXSTYLE) as u32,
        );
        let w = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        SetWindowPos(
            h,
            null_mut(),
            (owner.left + owner.right - w) / 2,
            (owner.top + owner.bottom - height) / 2,
            w,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    l.check(
        AUTO,
        "根据发送速度自动调整延迟",
        cfg.auto_delay,
        22,
        18,
        285,
    );
    let target = if cfg.rate == 0 {
        "全速".into()
    } else {
        format!("目标速度  {} 字/秒", cfg.rate)
    };
    l.label(&target, 329, 20, 195);
    l.label("按键延迟 (ms)", 22, 65, 118);
    l.label("Shift 延迟 (ms)", 285, 65, 125);
    for (id, delay, x, width) in [(DELAY, cfg.delay, 147, 85), (HOLD, cfg.hold, 418, 96)] {
        // ES_NUMBER would block the decimal point.
        let field = l.add(
            id,
            "EDIT",
            &delay.to_string(),
            ES_CENTER as u32,
            [x, 62, width, 25],
        );
        send(field, EM_SETLIMITTEXT, 16, 0);
    }
    // Preview in 100 ns units, matching the Windows waitable timer.
    let (period, guard) = auto_timing(10_000_000, cfg.rate);
    for (id, ticks, x, width) in [(PERIOD, period, 147, 85), (GUARD, guard, 418, 96)] {
        l.add(
            id,
            "STATIC",
            &(ticks as f64 / 10_000.0).to_string(),
            SS_CENTER | SS_CENTERIMAGE | SS_SUNKEN,
            [x, 62, width, 25],
        );
    }
    l.add(HELP, "STATIC", "", SS_NOPREFIX, [22, 101, 505, 23]);
    l.label("计时器", 22, 149, 100);
    l.combo(
        TIMER,
        &["自动（优先高精度）", "标准计时器", "线程休眠 (Sleep)"],
        cfg.timer as usize,
        147,
        145,
        224,
    );
    l.label("文件批量上限", 22, 195, 120);
    l.number(BATCH, cfg.batch, 147, 192, 85);
    l.label("1–64 个字符，适用于文件和压缩文本", 247, 195, 288);
    l.label("实际速度受计时精度、手动延迟和系统负载影响。", 22, 240, 495);
    l.button(DEFAULTS, "恢复默认", 20, 284, 125);
    l.add(
        IDOK,
        "BUTTON",
        "确定",
        BS_DEFPUSHBUTTON as u32,
        [297, 284, 105, 32],
    );
    l.button(IDCANCEL, "取消", 413, 284, 105);
    delay_mode(h);
}

fn apply_advanced(h: HWND, mut cfg: Settings) -> Result<Settings> {
    let error = |id, message: &str| {
        unsafe {
            SetFocus(child(h, id));
        }
        invalid(message)
    };
    let delay = |id, name: &str, max| {
        Delay::parse_ms(&get(child(h, id)), max).ok_or_else(|| {
            error(
                id,
                &format!("{name}应在 0–{max} 毫秒之间，最多 4 位小数，如 0.125"),
            )
        })
    };
    cfg.auto_delay = checked(child(h, AUTO));
    if !cfg.auto_delay {
        cfg.delay = delay(DELAY, "按键延迟", 1000)?;
        cfg.hold = delay(HOLD, "Shift 延迟", 500)?;
    }
    cfg.batch = get(child(h, BATCH))
        .parse::<u32>()
        .ok()
        .filter(|v| (1..=64).contains(v))
        .ok_or_else(|| error(BATCH, "文件批量上限应在 1–64 之间"))?;
    cfg.timer = TimerMode::from_index(send(child(h, TIMER), CB_GETCURSEL, 0, 0) as u32);
    Ok(cfg)
}

unsafe extern "system" fn advanced_proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_INITDIALOG => unsafe {
            SetWindowLongPtrW(h, GWLP_USERDATA, l);
            advanced_layout(h, &*(l as *const Settings));
            SetFocus(child(h, AUTO));
            return 0;
        },
        WM_CLOSE => unsafe {
            EndDialog(h, IDCANCEL as isize);
        },
        WM_COMMAND if w >> 16 == 0 => {
            let draft = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as *mut Settings;
            if draft.is_null() {
                return 0;
            }
            match w as i32 {
                AUTO => delay_mode(h),
                DEFAULTS => {
                    send(child(h, AUTO), BM_SETCHECK, 1, 0);
                    set(child(h, DELAY), "0");
                    set(child(h, HOLD), "0");
                    set(child(h, BATCH), "16");
                    send(child(h, TIMER), CB_SETCURSEL, 0, 0);
                    unsafe {
                        (*draft).delay = Delay::default();
                        (*draft).hold = Delay::default();
                    }
                    delay_mode(h);
                }
                IDOK => match apply_advanced(h, unsafe { (*draft).clone() }) {
                    Ok(values) => unsafe {
                        *draft = values;
                        EndDialog(h, IDOK as isize);
                    },
                    Err(e) => unsafe {
                        MessageBoxW(h, wide(&e.to_string()).as_ptr(), TITLE, MB_ICONWARNING);
                    },
                },
                IDCANCEL => unsafe {
                    EndDialog(h, IDCANCEL as isize);
                },
                _ => return 0,
            }
        }
        _ => return 0,
    }
    1
}
