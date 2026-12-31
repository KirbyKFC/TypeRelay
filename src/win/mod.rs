mod gui;
mod input;
mod timer;
mod worker;
use gui::*;
use std::{
    cell::RefCell,
    collections::VecDeque,
    io::Result,
    mem::size_of,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::Ordering::SeqCst,
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use typerelay::{
    invalid,
    pacing::Control,
    settings::{Ini, Settings},
    text,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};
use worker::{Job, Notice, Task, TextChoice};

const TRAY: u32 = WM_APP + 1;
const APP_ICON: *const u16 = 101 as _; // MAKEINTRESOURCEW, see TypeRelay.rc
const PANEL_CLASS: *const u16 = w!("TypeRelayPanel");
const MAIN_CLASS: *const u16 = w!("TypeRelayMain");
const TITLE: *const u16 = w!("TypeRelay · 键入助手");
enum Event {
    Click(i32),
    Changed,
    Drop(PathBuf),
    Tray,
    Close,
}
thread_local! {static QUEUE:RefCell<VecDeque<Event>>=const{RefCell::new(VecDeque::new())};}
fn push(event: Event) {
    QUEUE.with_borrow_mut(|q| q.push_back(event));
}

// Window callbacks can be re-entered synchronously. Run commands outside the callback
// to keep the UI state exclusively owned by the outer message loop.
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_COMMAND => {
            let id = (w & 0xffff) as i32;
            let code = w >> 16;
            if id == EDIT && code == EN_CHANGE as usize {
                push(Event::Changed)
            } else if code == 0 {
                push(Event::Click(id))
            }
        }
        WM_HOTKEY if w != 1 || unsafe { IsWindowEnabled(h) } != 0 => {
            push(Event::Click(if w == 1 { CLIP_RUN } else { STOP }))
        }
        WM_CLOSE => push(Event::Close),
        WM_DROPFILES => push(Event::Drop(drop_path(w as HDROP))),
        TRAY => match l as u32 {
            WM_LBUTTONDBLCLK => push(Event::Click(RESTORE)),
            WM_RBUTTONUP => push(Event::Tray),
            _ => {}
        },
        WM_MOUSEACTIVATE
            if unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32 & WS_EX_NOACTIVATE != 0 =>
        {
            return MA_NOACTIVATE as isize;
        }
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    0
}

struct Active {
    control: Arc<Control>,
    thread: JoinHandle<()>,
    rx: Receiver<Notice>,
    sending: bool,
}
struct App {
    main: HWND,
    panel: HWND,
    path: PathBuf,
    cfg: Settings,
    active: Option<Active>,
    tray: bool,
    hide_at: Option<Instant>,
    quit: bool,
}
impl App {
    fn ctrl(&self, id: i32) -> HWND {
        child(self.main, id)
    }
    fn flag(&self, id: i32) -> bool {
        checked(self.ctrl(id))
    }
    fn status(&self, s: &str) {
        set(self.ctrl(STATUS), s);
        set(child(self.panel, PROGRESS), s)
    }
    fn restore(&self) {
        unsafe {
            ShowWindow(self.main, SW_RESTORE);
            SetForegroundWindow(self.main);
        }
    }
    fn hint(&self) {
        let (file, text, hint) = if self.flag(FRAMES) {
            ("补传文件", "补传压缩文本", "补传码示例  标签:1,3-4")
        } else {
            ("续传文件", "续传压缩文本", "断点  实收数:末尾 8–32 个字符")
        };
        set(self.ctrl(RESUME), file);
        set(self.ctrl(RESUME_TEXT), text);
        set(self.ctrl(ENTRY_HINT), hint);
    }
    fn edit(&self, s: &str) {
        set(self.ctrl(EDIT), &text::crlf(s));
        // Multiline EDIT may omit EN_CHANGE on WM_SETTEXT.
        self.count();
    }
    fn count(&self) {
        let raw = get(self.ctrl(EDIT));
        let s = text::normalize(&raw);
        let lines = usize::from(!s.is_empty()) + s.matches('\n').count();
        set(
            self.ctrl(COUNT),
            &format!("{} 个字符 · {lines} 行", s.chars().count()),
        );
    }
    fn settings(&self) -> Result<Settings> {
        let n = |id, name: &str, min: u32, max: u32| {
            get(self.ctrl(id))
                .parse::<u32>()
                .ok()
                .filter(|x| *x >= min && *x <= max)
                .ok_or_else(|| std::io::Error::other(format!("{name}应在 {min}–{max} 之间")))
        };
        let index = |id| send(self.ctrl(id), CB_GETCURSEL, 0, 0).max(0) as usize;
        Ok(Settings {
            scan: index(MODE) == 0,
            encoding: index(ENCODING),
            newline: index(NEWLINE),
            countdown: n(COUNTDOWN, "倒计时", 0, 30)?,
            rate: n(RATE, "速度", 0, 10000)?,
            threshold: n(LIMIT, "确认字数", 1, 1000000)?,
            spaces: self.flag(SPACES),
            top: self.flag(TOP),
            confirm: self.flag(CONFIRM),
            hide: self.flag(HIDE),
            frames: self.flag(FRAMES),
            ..self.cfg.clone()
        })
    }
    fn timing_hint(&self) {
        set(
            self.ctrl(TIMING_HINT),
            if self.cfg.auto_delay {
                "按键和 Shift 延迟随速度自动调整"
            } else {
                "已启用手动延迟，可在高级设置中调整"
            },
        );
    }
    fn save(&self) -> Result<()> {
        self.store(&self.settings()?)
    }
    fn store(&self, settings: &Settings) -> Result<()> {
        let mut ini = Ini::load(&self.path)?;
        settings.store(&mut ini);
        ini.save(&self.path)
    }
    fn enable(&self, busy: bool) {
        for id in (CLIP..=LIMIT).chain([COMPRESS, RESUME_TEXT, SEND_RECEIVER, ADVANCED]) {
            if !matches!(id, COUNT | DELAY | HOLD | BATCH) {
                unsafe {
                    EnableWindow(self.ctrl(id), (!busy) as i32);
                }
            }
        }
        unsafe {
            EnableWindow(self.ctrl(STOP), busy as i32);
        }
    }
    fn start(&mut self, task: Task) -> Result<()> {
        if self.active.is_some() {
            return Ok(());
        }
        if let Task::Load(path) | Task::File { path, .. } = &task
            && let Some(dir) = path.parent()
        {
            self.cfg.dir = dir.to_string_lossy().into_owned()
        }
        let settings = self.settings()?;
        let control = Arc::new(Control::new(settings.rate));
        let (tx, rx) = mpsc::channel();
        let job = Job {
            settings,
            path: self.path.clone(),
            control: control.clone(),
            tx,
        };
        let status = match &task {
            Task::File { .. } => "正在计算 SHA-256 并核对传输范围…",
            Task::Load(_) => "正在读取文本…",
            Task::Receiver => "准备发送接收页源码，请点击目标端的空白记事本…",
            Task::Compressed { .. } => "正在压缩文本并核对传输范围…",
            _ => "正在准备文本…",
        };
        let thread = thread::Builder::new()
            .name("typerelay-sender".into())
            .spawn(move || job.run(task))?;
        self.hide_at = None;
        unsafe {
            ShowWindow(self.panel, SW_HIDE);
            RegisterHotKey(self.main, 2, MOD_NOREPEAT, VK_ESCAPE as u32);
        }
        self.active = Some(Active {
            control,
            rx,
            thread,
            sending: false,
        });
        self.enable(true);
        self.status(status);
        Ok(())
    }
    fn stop(&self) {
        if let Some(a) = &self.active {
            a.control.stopped.store(true, SeqCst);
        }
    }
    fn finish(&mut self, s: &str) {
        if let Some(a) = self.active.take() {
            a.control.stopped.store(true, SeqCst);
            let _ = a.thread.join();
            unsafe {
                UnregisterHotKey(self.main, 2);
            }
            self.enable(false);
            self.status(s);
            if a.sending {
                self.hide_at = Some(Instant::now() + Duration::from_secs(8));
                set(child(self.panel, PAUSE), "已结束");
            }
        }
    }
    fn poll(&mut self) {
        if self.hide_at.is_some_and(|t| t <= Instant::now()) {
            unsafe {
                ShowWindow(self.panel, SW_HIDE);
            }
            self.hide_at = None;
        }
        while let Some(active) = &self.active {
            match active.rx.try_recv() {
                Ok(Notice::Confirm(message, reply)) => {
                    let yes = unsafe {
                        MessageBoxW(
                            self.main,
                            wide(&message).as_ptr(),
                            TITLE,
                            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
                        ) == IDYES
                    };
                    let _ = reply.send(yes);
                }
                Ok(Notice::ChooseText {
                    total,
                    remaining,
                    reply,
                }) => {
                    // Let the modal dialog handle Escape before the countdown.
                    unsafe {
                        UnregisterHotKey(self.main, 2);
                    }
                    let choice = choose_text(self.main, total, remaining);
                    unsafe {
                        RegisterHotKey(self.main, 2, MOD_NOREPEAT, VK_ESCAPE as u32);
                        if (matches!(choice, TextChoice::Cancel)
                            || (remaining == 0 && matches!(choice, TextChoice::Skip)))
                            && (IsWindowVisible(self.main) == 0 || IsIconic(self.main) != 0)
                        {
                            ShowWindow(self.main, SW_RESTORE);
                        }
                    }
                    let _ = reply.send(choice);
                }
                Ok(Notice::Loaded(text)) => self.edit(&text),
                Ok(Notice::Countdown(s)) => {
                    if !active.sending {
                        if self.flag(HIDE) && unsafe { IsWindowVisible(self.main) } != 0 {
                            unsafe {
                                ShowWindow(
                                    self.main,
                                    if self.tray { SW_HIDE } else { SW_MINIMIZE },
                                );
                            }
                        }
                        self.active.as_mut().unwrap().sending = true;
                        set(child(self.panel, PAUSE), "暂停");
                        unsafe {
                            ShowWindow(self.panel, SW_SHOWNOACTIVATE);
                        }
                    }
                    self.status(&s)
                }
                Ok(Notice::Status(s)) => self.status(&s),
                Ok(Notice::Done(s)) => self.finish(&s),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.finish("后台任务异常退出，请核对接收状态")
                }
            }
        }
    }
    fn click(&mut self, id: i32) -> Result<()> {
        match id {
            EXIT => {
                self.stop();
                self.quit = true;
            }
            RESTORE => self.restore(),
            CLOSE_PANEL => unsafe {
                ShowWindow(self.panel, SW_HIDE);
            },
            STOP => self.stop(),
            PAUSE | SLOW | FAST => {
                if let Some(a) = &self.active {
                    if id == PAUSE {
                        let was = a.control.paused.fetch_xor(true, SeqCst);
                        set(
                            child(self.panel, PAUSE),
                            if was {
                                "暂停"
                            } else {
                                "已核对位置，继续"
                            },
                        );
                    } else {
                        let old = a.control.rate.load(SeqCst);
                        let new = match (old, id) {
                            (0, SLOW) => 10000,
                            (0, _) => 0,
                            (_, SLOW) => (old / 2).max(1),
                            _ => (old * 2).min(10000),
                        };
                        a.control.rate.store(new, SeqCst);
                        set(self.ctrl(RATE), &new.to_string());
                    }
                }
            }
            _ if self.active.is_some() => {}
            TOP => topmost(self.main, self.flag(TOP)),
            FRAMES => self.hint(),
            ADVANCED => {
                let mut draft = self.settings()?;
                if advanced(self.main, &mut draft)? {
                    self.store(&draft)?;
                    self.cfg = draft;
                    self.timing_hint();
                }
            }
            CLEAR => self.edit(""),
            CLIP | CLIP_RUN => {
                let value = clipboard(self.main)?;
                self.edit(&value);
                if id == CLIP_RUN {
                    self.start(Task::Text(value))?
                }
            }
            START => self.start(Task::Text(get(self.ctrl(EDIT))))?,
            SEND_RECEIVER => self.start(Task::Receiver)?,
            OPEN => {
                if let Some(path) = choose(self.main, &self.cfg.dir, "打开文本文件") {
                    self.start(Task::Load(path))?
                }
            }
            FILE | RESUME | COMPRESS | RESUME_TEXT => {
                let entry = if matches!(id, RESUME | RESUME_TEXT) {
                    let value = get(self.ctrl(ENTRY));
                    if value.is_empty() {
                        return Err(invalid("请在右侧填写接收页的断点或补传码"));
                    }
                    Some(value)
                } else {
                    None
                };
                if matches!(id, COMPRESS | RESUME_TEXT) {
                    self.start(Task::Compressed {
                        value: get(self.ctrl(EDIT)),
                        entry,
                    })?
                } else if let Some(path) = choose(self.main, &self.cfg.dir, "选择发送的原始文件")
                {
                    self.start(Task::File { path, entry })?
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Click(id) => self.click(id)?,
            Event::Changed => self.count(),
            Event::Drop(path) => self.start(Task::Load(path))?,
            Event::Close => {
                if self.active.is_some() {
                    self.stop()
                } else if self.tray {
                    self.save()?;
                    unsafe {
                        ShowWindow(self.main, SW_HIDE);
                    }
                } else {
                    self.quit = true;
                }
            }
            Event::Tray => unsafe {
                let menu = CreatePopupMenu();
                for (id, s) in [
                    (RESTORE, "显示窗口"),
                    (START, "开始输入文本"),
                    (STOP, "停止"),
                    (EXIT, "退出"),
                ] {
                    AppendMenuW(menu, MF_STRING, id as usize, wide(s).as_ptr());
                }
                let mut p = POINT::default();
                GetCursorPos(&mut p);
                SetForegroundWindow(self.main);
                TrackPopupMenu(menu, TPM_RIGHTBUTTON, p.x, p.y, 0, self.main, null());
                PostMessageW(self.main, WM_NULL, 0, 0);
                DestroyMenu(menu);
            },
        }
        Ok(())
    }
}

pub fn run() {
    // Handles created on this thread stay here. No worker ever receives an HWND from the UI.
    unsafe {
        let mutex = CreateMutexW(null(), 0, w!("Local\\TypeRelay.Base47.v1"));
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            let old = FindWindowW(MAIN_CLASS, null());
            if !old.is_null() {
                ShowWindow(old, SW_RESTORE);
                SetForegroundWindow(old);
            }
            CloseHandle(mutex);
            return;
        }
        if let Err(e) = windows() {
            MessageBoxW(
                null_mut(),
                wide(&e.to_string()).as_ptr(),
                TITLE,
                MB_ICONERROR,
            );
        }
        if !mutex.is_null() {
            CloseHandle(mutex);
        }
    }
}
fn windows() -> Result<()> {
    let path = std::env::current_exe()?.with_file_name("type-clipboard.ini");
    let cfg = Settings::read(&Ini::load(&path)?);
    unsafe {
        let instance = GetModuleHandleW(null());
        let mut icon = LoadIconW(instance, APP_ICON);
        if icon.is_null() {
            icon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        for name in [MAIN_CLASS, PANEL_CLASS] {
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
                lpszClassName: name,
                hIcon: icon,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rect = RECT {
            right: 780,
            bottom: 630,
            ..Default::default()
        };
        AdjustWindowRect(&mut rect, style, 0);
        let main = CreateWindowExW(
            0,
            MAIN_CLASS,
            TITLE,
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        let x = (GetSystemMetrics(SM_CXSCREEN) - 734).max(0) / 2;
        let panel = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_DLGMODALFRAME,
            PANEL_CLASS,
            TITLE,
            WS_POPUP,
            x,
            8,
            740,
            100,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if main.is_null() || panel.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let font = CreateFontW(
            -16,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            w!("Microsoft YaHei UI"),
        );
        layout(main, panel, &cfg, font);
        // Use the small frame directly for the caption and notification area.
        let small_icon = LoadImageW(
            instance,
            APP_ICON,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            0,
        );
        if !small_icon.is_null() {
            send(main, WM_SETICON, ICON_SMALL as usize, small_icon as isize);
        }
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: main,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            hIcon: if small_icon.is_null() {
                icon
            } else {
                small_icon
            },
            uCallbackMessage: TRAY,
            ..Default::default()
        };
        let tip = wide("TypeRelay · 双击恢复，右键退出");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        let tray = Shell_NotifyIconW(NIM_ADD, &data) != 0;
        let mut app = App {
            main,
            panel,
            path,
            cfg,
            active: None,
            tray,
            hide_at: None,
            quit: false,
        };
        app.hint();
        app.timing_hint();
        app.enable(false);
        if RegisterHotKey(main, 1, MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, b'V' as u32) == 0 {
            app.status("Ctrl+Alt+V 正被占用，请使用窗口按钮");
        }
        DragAcceptFiles(main, 1);
        SetTimer(main, 1, 100, None);
        ShowWindow(main, SW_SHOW);
        let mut msg = MSG::default();
        while !app.quit && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd == app.ctrl(EDIT) || IsDialogMessageW(main, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            while let Some(event) = QUEUE.with_borrow_mut(|q| q.pop_front()) {
                if let Err(e) = app.handle(event) {
                    app.status(&e.to_string());
                    MessageBoxW(main, wide(&e.to_string()).as_ptr(), TITLE, MB_ICONWARNING);
                }
                if app.quit {
                    break;
                }
            }
            if !app.quit {
                app.poll();
            }
        }
        app.stop();
        app.finish("退出");
        let saved = app.save();
        UnregisterHotKey(main, 1);
        KillTimer(main, 1);
        Shell_NotifyIconW(NIM_DELETE, &data);
        DestroyWindow(panel);
        DestroyWindow(main);
        if !small_icon.is_null() {
            DestroyIcon(small_icon);
        }
        DeleteObject(font);
        saved
    }
}
