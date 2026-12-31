use super::*;
use std::{ffi::OsString, os::windows::ffi::OsStringExt};
use typerelay::{
    pacing::{auto_timing, batch_size},
    settings::{Delay, TimerMode},
};
use windows_sys::Win32::{
    System::{DataExchange::*, Memory::*},
    UI::Controls::Dialogs::*,
};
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
pub fn dialog(parent: HWND, prompt: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(parent, wide(prompt).as_ptr(), TITLE, flags | MB_TOPMOST) }
}
pub fn confirm(parent: HWND, prompt: &str) -> bool {
    dialog(parent, prompt, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES
}

pub fn timing(ui: &Desk, cfg: &Settings) {
    ui.set_rate(cfg.rate.to_string().into());
    ui.set_batch(cfg.batch.to_string().into());
    ui.set_auto_delay(cfg.auto_delay);
    ui.set_delay(cfg.delay.to_string().into());
    ui.set_guard(cfg.hold.to_string().into());
    ui.set_timer_mode(cfg.timer as i32);
    preview(ui);
}
pub fn populate(ui: &Desk, cfg: &Settings, ini: &Ini) {
    timing(ui, cfg);
    ui.set_countdown(cfg.countdown.to_string().into());
    ui.set_threshold(cfg.threshold.to_string().into());
    ui.set_newline(cfg.newline as _);
    ui.set_encoding(cfg.encoding as _);
    ui.set_input_mode(i32::from(!cfg.scan));
    ui.set_spaces(cfg.spaces);
    ui.set_top(cfg.top);
    ui.set_confirm(cfg.confirm);
    ui.set_hide_main(cfg.hide);
    ui.set_frames(cfg.frames);
    ui.set_private(ini.get("privacy", "pause") == Some("1"));
    ui.set_mask(ini.get("privacy", "mask") == Some("1"));
    ui.set_visible_panel(ini.get("window", "float") != Some("0"));
}
fn number(s: slint::SharedString, lo: u32, hi: u32, name: &str) -> Result<u32> {
    s.trim()
        .parse()
        .ok()
        .filter(|n| (lo..=hi).contains(n))
        .ok_or_else(|| invalid(&format!("{name}应为 {lo}–{hi} 之间的整数")))
}
fn speed(ui: &Desk) -> Result<u32> {
    number(ui.get_rate(), 0, 10000, "速度")
}
fn batch(ui: &Desk) -> Result<u32> {
    number(ui.get_batch(), 1, 64, "文件批量上限")
}
pub fn preview(ui: &Desk) {
    let ticks = speed(ui).ok().map(|n| auto_timing(10_000_000, n));
    let ms =
        |t: Option<i64>| t.map_or_else(|| "—".into(), |t| (t as f64 / 10000.0).to_string().into());
    ui.set_auto_key(ms(ticks.map(|p| p.0)));
    ui.set_auto_shift(ms(ticks.map(|p| p.1)));
    let single =
        !ui.get_auto_delay() && Delay::parse_ms(&ui.get_delay(), 1000) != Some(Delay::default());
    ui.set_preview(
        match (speed(ui), batch(ui)) {
            (Ok(r), Ok(b)) => format!(
                "当前文件和压缩文本每批最多 {} 字符。",
                batch_size(b, r, single)
            ),
            (Err(e), _) | (_, Err(e)) => e.to_string(),
        }
        .into(),
    );
}
pub fn settings(ui: &Desk, mut cfg: Settings) -> Result<Settings> {
    cfg.rate = speed(ui)?;
    cfg.batch = batch(ui)?;
    cfg.countdown = number(ui.get_countdown(), 0, 30, "倒计时")?;
    cfg.threshold = number(ui.get_threshold(), 1, 1000000, "长文本确认阈值")?;
    cfg.auto_delay = ui.get_auto_delay();
    if !cfg.auto_delay {
        cfg.delay = Delay::parse_ms(&ui.get_delay(), 1000)
            .ok_or_else(|| invalid("按键延迟应为 0–1000 毫秒，最多 4 位小数"))?;
        cfg.hold = Delay::parse_ms(&ui.get_guard(), 500)
            .ok_or_else(|| invalid("Shift 延迟应为 0–500 毫秒，最多 4 位小数"))?;
    }
    cfg.timer = TimerMode::from_index(ui.get_timer_mode() as _);
    cfg.newline = ui.get_newline().clamp(0, 2) as _;
    cfg.encoding = ui.get_encoding().clamp(0, 2) as _;
    cfg.scan = ui.get_input_mode() == 0;
    cfg.spaces = ui.get_spaces();
    cfg.top = ui.get_top();
    cfg.frames = ui.get_frames();
    cfg.hide = ui.get_hide_main();
    cfg.confirm = ui.get_confirm();
    Ok(cfg)
}
