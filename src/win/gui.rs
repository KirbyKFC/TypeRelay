use super::*;
use std::{ffi::OsString, os::windows::ffi::OsStringExt};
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
    l.label("倒计时 (秒)", 20, 411, 91);
    l.number(COUNTDOWN, cfg.countdown, 113, 408, 46);
    l.label("字符间隔 (ms)", 175, 411, 108);
    l.number(DELAY, cfg.delay, 286, 408, 58);
    l.label("Shift 间隔 (ms)", 360, 411, 117);
    l.number(HOLD, cfg.hold, 478, 408, 56);
    l.label("文件批量 (1–64)", 557, 411, 131);
    l.number(BATCH, cfg.batch, 695, 408, 65);
    l.label("限速 (字/秒)", 20, 451, 98);
    l.number(RATE, cfg.rate, 119, 448, 75);
    l.label("0 不限速，上限 10000", 206, 451, 173);
    l.check(CONFIRM, "普通文本超过", cfg.confirm, 438, 447, 136);
    l.number(LIMIT, cfg.threshold, 574, 448, 88);
    l.label("字需确认", 680, 451, 80);
    l.label(
        "请选美式英文、关闭 Caps Lock。倒计时内点进目标窗口。Ctrl+Alt+V 读取并发送，Esc 停止。",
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
