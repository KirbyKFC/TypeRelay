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
        atomic::{AtomicBool, Ordering::SeqCst},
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
const TITLE: *const u16 = w!("TypeRelay · 键入助手");
mod library;
mod panel;
use library::{FILE, Library, PACKED, PAGE, PHRASE, Record, Reply, Request, TEXT};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, ModelRc, VecModel};
slint::slint! {#[edition = "1.19"] export { Desk, Item } from "src/win/desk.slint";}
const WAKE: u32 = WM_APP + 2;

enum Event {
    Action(String, i32),
    Drop(PathBuf),
}
thread_local! {static QUEUE:RefCell<VecDeque<Event>>=const{RefCell::new(VecDeque::new())};}
thread_local! {static APP:RefCell<Option<App>>=const{RefCell::new(None)};}
// Post to the event loop instead of continuously polling channels. Win32
// modal dialogs and window positioning may re-enter the window procedures.
fn wake() {
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, SeqCst) {
        return;
    }
    if slint::invoke_from_event_loop(|| {
        PENDING.store(false, SeqCst);
        APP.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                if let Some(app) = slot.as_mut() {
                    app.tick();
                }
            } else {
                slint::Timer::single_shot(Duration::from_millis(10), wake);
            }
        });
    })
    .is_err()
    {
        PENDING.store(false, SeqCst);
    }
}

struct UiSender<T>(mpsc::Sender<T>);
impl<T> UiSender<T> {
    fn send(&self, value: T) -> std::result::Result<(), mpsc::SendError<T>> {
        self.0.send(value)?;
        wake();
        Ok(())
    }
}
fn push(event: Event) {
    QUEUE.with_borrow_mut(|q| q.push_back(event));
    wake();
}
fn action(name: &str, id: i32) {
    push(Event::Action(name.to_owned(), id))
}
#[derive(Default)]
struct Activity {
    countdown: bool,
    running: bool,
    paused: bool,
    focused: bool,
    show_after_pause: bool,
}
struct Active {
    control: Arc<Control>,
    thread: JoinHandle<()>,
    rx: Receiver<Notice>,
    state: Activity,
    snapshot: Option<Record>,
}
struct App {
    main: HWND,
    ui: Desk,
    panel: panel::Panel,
    db: Library,
    search_timer: slint::Timer,
    count_timer: slint::Timer,
    path: PathBuf,
    cfg: Settings,
    active: Option<Active>,
    pins: Vec<(i32, String)>,
    show_pins: bool,
    undo: Option<slint::SharedString>,
    result_until: Option<Instant>,
    returning_to: i32,
    quit: bool,
}

impl App {
    fn status(&self, msg: &str) {
        self.ui.set_message(msg.into());
    }
    fn warn(&self, msg: &str) {
        self.ui.set_warning(msg.into());
    }
    fn count(&self) {
        let value = self.ui.get_draft();
        self.count_timer.stop();
        let lines = usize::from(!value.is_empty())
            + value.as_bytes().iter().filter(|&&b| b == b'\n').count();
        self.ui
            .set_counts(format!("{} 个字符  ·  {lines} 行", value.chars().count()).into());
    }
    fn replace(&mut self, value: &str, ask: bool) -> bool {
        let old = self.ui.get_draft();
        let mut s = text::normalize(value);
        if ask && !old.is_empty() && s != old.as_str() {
            match dialog(
                self.main,
                "文本窗口中有草稿。\n\n是   替换草稿\n否   追加到末尾\n取消   保持原样",
                MB_YESNOCANCEL | MB_ICONQUESTION | MB_DEFBUTTON3,
            ) {
                IDYES => {}
                IDNO => s.insert_str(0, &old),
                _ => return false,
            }
        }
        self.undo = Some(old);
        self.ui.set_can_undo(true);
        self.ui.set_draft(s.into());
        self.count();
        true
    }
    fn save(&mut self) -> Result<()> {
        if self.active.is_some() {
            return Ok(());
        }
        self.cfg = settings(&self.ui, self.cfg.clone())?;
        let mut ini = Ini::load(&self.path)?;
        self.cfg.store(&mut ini);
        ini.set("privacy", "pause", self.ui.get_private() as u8);
        ini.set("privacy", "mask", self.ui.get_mask() as u8);
        ini.set("window", "float", self.ui.get_visible_panel() as u8);
        panel::remember(&mut ini);
        ini.save(&self.path)
    }
    fn hide(&self) {
        unsafe {
            ShowWindow(self.main, SW_HIDE);
        }
    }
    fn show(&mut self) {
        self.show_pins = false;
        self.ui.set_top(true);
        unsafe {
            ShowWindow(self.main, SW_RESTORE);
            topmost(self.main, true);
            SetForegroundWindow(self.main);
        }
    }
    fn restore(&mut self) {
        if let Some(a) = &mut self.active {
            if !a.state.running {
                a.control.stopped.store(true, SeqCst);
                a.thread.thread().unpark();
            } else if !a.state.paused || !a.control.paused.load(SeqCst) {
                a.state.show_after_pause = true;
                a.control.paused.store(true, SeqCst);
                return;
            }
        }
        self.show()
    }
    fn panel(&mut self) {
        let state = self.active.as_ref().map(|a| &a.state);
        let live = state.is_some_and(|a| a.countdown || a.running)
            || self.result_until.is_some_and(|t| Instant::now() < t);
        let visible = live || self.ui.get_visible_panel();
        let paused = state.is_some_and(|a| a.paused);
        let focused = state.is_some_and(|a| a.focused);
        let text = if live {
            if self.ui.get_warning().is_empty() {
                self.ui.get_message().to_string()
            } else {
                self.ui.get_warning().to_string()
            }
        } else {
            String::new()
        };
        let view = panel::View {
            text,
            live,
            finished: state.is_none(),
            waiting: state.is_some_and(|a| !a.running),
            paused,
            focused,
            pins: self.show_pins.then(|| self.pins.clone()),
        };
        panel::update(self.panel.hwnd, view, visible);
    }

    fn start(&mut self, task: Task, mode: Option<i32>) -> Result<()> {
        if self.active.is_some() {
            return Err(invalid("已有任务在进行，请先停止或等待完成"));
        }
        if let Task::Load(path) | Task::File { path, .. } = &task
            && !self.ui.get_private()
            && !self.ui.get_once()
            && let Some(dir) = path.parent()
        {
            self.cfg.dir = dir.to_string_lossy().into_owned();
        }
        self.save()?;
        let mut cfg = self.cfg.clone();
        if let Some(m) = mode {
            cfg.scan = m & 1 != 0;
            cfg.spaces = m & 2 != 0;
            cfg.frames = m & 4 != 0;
            cfg.newline = ((m >> 3) & 3).min(2) as _;
        }
        let mode = (cfg.scan as i32)
            | ((cfg.spaces as i32) << 1)
            | ((cfg.frames as i32) << 2)
            | ((cfg.newline as i32) << 3);
        let snapshot = if self.ui.get_private() || self.ui.get_once() {
            None
        } else {
            let record = |kind, value| {
                Some(Record {
                    kind,
                    value,
                    mode,
                    ..Record::default()
                })
            };
            match &task {
                Task::Text(s) => record(TEXT, s.clone()),
                Task::Compressed { value, .. } => record(PACKED, value.clone()),
                Task::File { path, .. } => {
                    record(FILE, Arc::new(path.to_string_lossy().into_owned()))
                }
                _ => None,
            }
        };
        let control = Arc::new(Control::new(cfg.rate));
        let (tx, rx) = mpsc::channel();
        let job = Job {
            settings: cfg,
            path: self.path.clone(),
            control: control.clone(),
            tx: UiSender(tx),
        };
        let status = match &task {
            Task::File { .. } => "正在计算 SHA-256 与传输范围…",
            Task::Load(_) => "正在读取文本…",
            Task::Receiver => "准备发送接收页源码…",
            Task::Compressed { .. } => "正在压缩文本并检查进度…",
            Task::Text(_) => "正在准备文本…",
        };
        let thread = thread::Builder::new()
            .name("typerelay-sender".into())
            .spawn(move || job.run(task))?;
        self.active = Some(Active {
            control,
            thread,
            rx,
            state: Activity::default(),
            snapshot,
        });
        self.show_pins = false;
        self.result_until = None;
        unsafe {
            RegisterHotKey(self.panel.hwnd, 2, MOD_NOREPEAT, VK_ESCAPE as _);
        }
        self.ui.set_busy(true);
        self.status(status);
        Ok(())
    }
    fn stop(&self) {
        if let Some(a) = &self.active {
            a.control.stopped.store(true, SeqCst);
            a.thread.thread().unpark();
        }
    }
    fn finish(&mut self, msg: &str) {
        if let Some(a) = self.active.take() {
            a.control.stopped.store(true, SeqCst);
            a.thread.thread().unpark();
            let _ = a.thread.join();
            unsafe {
                UnregisterHotKey(self.panel.hwnd, 2);
            }
            self.ui.set_busy(false);
            self.ui.set_paused(false);
            self.status(msg);
            if msg.starts_with("已停止") || msg.contains("中断 ·") {
                self.warn(msg);
            }
            if a.state.countdown || a.state.running {
                self.result_until = Some(Instant::now() + Duration::from_secs(5));
                slint::Timer::single_shot(Duration::from_millis(5010), wake);
            }
            if a.state.show_after_pause {
                self.show();
            }
        }
    }
    fn poll(&mut self) -> Result<()> {
        while let Some(a) = &mut self.active {
            let notice = match a.rx.try_recv() {
                Ok(n) => n,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => {
                    self.finish("已停止 · 发送线程异常退出");
                    break;
                }
            };
            match notice {
                Notice::Confirm(s, tx) => {
                    let _ = tx.send(confirm(self.main, &s));
                }
                Notice::ChooseText {
                    total,
                    remaining,
                    reply,
                } => {
                    let _ = reply.send(choose_text(self.main, total, remaining));
                }
                Notice::Loaded(s) => {
                    self.replace(&s, true);
                }
                Notice::Countdown(s) => {
                    let first = !a.state.countdown;
                    a.state.countdown = true;
                    if first && self.cfg.hide {
                        self.hide();
                    }
                    self.status(&s);
                }
                Notice::Status(s) => {
                    a.state.running = true;
                    self.status(&s);
                }
                Notice::State { paused, focused } => {
                    a.state.paused = paused;
                    a.state.focused = focused;
                    self.ui.set_paused(paused);
                    if paused && std::mem::take(&mut a.state.show_after_pause) {
                        self.show();
                    }
                }
                Notice::TextMode { scan, skipped } => {
                    if let Some(r) = &mut a.snapshot {
                        r.mode = (r.mode & !1) | i32::from(scan);
                        if skipped > 0 {
                            r.meta = format!("  已忽略 {skipped}");
                        }
                    }
                }
                Notice::Outcome {
                    sent,
                    total,
                    complete,
                } => {
                    if sent > 0 {
                        self.ui.set_once(false);
                        if let Some(mut r) = a.snapshot.take() {
                            r.status = if !complete {
                                "已中断"
                            } else if r.kind == TEXT {
                                "本机已发"
                            } else {
                                "待核对"
                            }
                            .into();
                            r.meta = format!("{sent}/{total}{}", r.meta);
                            self.db.request(Request::Save(r))?;
                        }
                    }
                }
                Notice::Done(s) => self.finish(&s),
            }
        }
        Ok(())
    }
    fn group(&self) -> i32 {
        match (self.ui.get_page(), self.ui.get_tab()) {
            (2, _) => PHRASE,
            (_, 1) => FILE,
            _ => TEXT,
        }
    }
    fn refresh(&self) -> Result<()> {
        self.search_timer.stop();
        if matches!(self.ui.get_page(), 2 | 3) {
            self.db.query(
                self.group(),
                self.ui.get_query().to_string(),
                (self.ui.get_number() - 1).max(0) as usize,
                self.ui.get_mask(),
            )?;
        }
        Ok(())
    }
    fn nav(&mut self, page: i32) -> Result<()> {
        if self.ui.get_page() <= 1 {
            self.returning_to = self.ui.get_page();
        }
        self.db.cancel_query();
        self.ui.set_page(page);
        self.ui.set_query("".into());
        self.ui.set_number(1);
        self.ui.set_more(false);
        self.ui.set_rows(ModelRc::default());
        self.refresh()
    }
    fn item(&self, r: Record) -> Item {
        let (heading, detail) = if r.kind == PHRASE {
            (r.name, Arc::unwrap_or_clone(r.value))
        } else {
            let kind = match r.kind {
                FILE => "文件",
                PACKED => "压缩",
                _ if r.mode & 1 != 0 => "扫描码",
                _ => "Unicode",
            };
            let shown = if self.ui.get_mask() {
                "内容已隐藏".into()
            } else {
                Arc::unwrap_or_clone(r.value)
            };
            (shown, format!("{kind}   ·   {}", r.meta))
        };
        Item {
            key: r.id,
            kind: r.kind,
            pinned: r.pinned,
            heading: heading.into(),
            detail: detail.into(),
            badge: r.status.into(),
        }
    }
    fn records(&mut self) -> Result<()> {
        while let Ok(reply) = self.db.recv.try_recv() {
            match reply {
                Reply::Changed { pins } => {
                    if pins {
                        self.db.request(Request::Pins)?;
                    }
                    self.refresh()?;
                }
                Reply::Error(e) => self.warn(&e),
                Reply::List(seq, rows) if self.db.current(seq) => {
                    if rows.is_empty() && self.ui.get_number() > 1 {
                        self.ui.set_number(self.ui.get_number() - 1);
                        self.refresh()?;
                        continue;
                    }
                    self.ui.set_more(rows.len() > PAGE);
                    self.ui.set_rows(ModelRc::new(VecModel::from(
                        rows.into_iter()
                            .take(PAGE)
                            .map(|r| self.item(r))
                            .collect::<Vec<_>>(),
                    )));
                }
                Reply::List(..) => {}
                Reply::Pins(rows) => {
                    self.pins = rows.iter().map(|r| (r.id, r.name.clone())).collect();
                    self.ui.set_pins(ModelRc::new(VecModel::from(
                        rows.into_iter().map(|r| self.item(r)).collect::<Vec<_>>(),
                    )));
                }
                Reply::Loaded(r, op) => self.loaded(r, &op)?,
            }
        }
        Ok(())
    }
    fn file(&mut self, path: PathBuf) -> Result<()> {
        if !path.is_file() {
            return Err(invalid("文件不存在，请重新选择"));
        }
        self.ui.set_path(path.to_string_lossy().into_owned().into());
        self.ui
            .set_file_info(format!("{} 字节", path.metadata()?.len()).into());
        self.nav(1)
    }
    fn loaded(&mut self, r: Record, op: &str) -> Result<()> {
        if op == "verify" {
            if r.status == "待核对"
                && confirm(self.main, "已在接收页确认 PASS 并核对内容或 SHA-256 吗？")
            {
                self.db.request(Request::Verify(r.id))?;
            } else if r.status != "待核对" {
                self.status(&format!("{} · {} · 仅记录本机发送进度", r.status, r.meta));
            }
        } else if op == "edit" {
            self.ui.set_editing_id(r.id);
            self.ui.set_phrase_name(r.name.into());
            self.ui.set_phrase_body(r.value.as_str().into());
            self.nav(6)?;
        } else if r.kind == FILE {
            let path = PathBuf::from(r.value.as_str());
            if !path.is_file() {
                if confirm(self.main, "原路径的文件已丢失。重新选择文件吗？")
                    && let Some(new) = choose(self.main, &self.cfg.dir, "重新定位文件")
                {
                    self.file(new)?;
                    self.ui.set_resume_file(op == "resume");
                    self.ui.set_frames(r.mode & 4 != 0);
                }
            } else if op == "resend" {
                self.start(Task::File { path, entry: None }, Some(r.mode))?;
            } else {
                self.file(path)?;
                self.ui.set_frames(r.mode & 4 != 0);
                self.ui.set_resume_file(op == "resume");
                self.ui.set_entry("".into());
            }
        } else if op == "resend" {
            let mode = (r.kind != PHRASE).then_some(r.mode);
            let task = if r.kind == PACKED {
                Task::Compressed {
                    value: r.value,
                    entry: None,
                }
            } else {
                Task::Text(r.value)
            };
            self.start(task, mode)?;
        } else if self.replace(&r.value, true) {
            if r.kind != PHRASE {
                self.ui.set_compress(r.kind == PACKED);
                self.ui.set_resume_text(op == "resume");
                if r.kind == PACKED {
                    self.ui.set_frames(r.mode & 4 != 0);
                    self.ui.set_entry("".into());
                }
            }
            self.nav(0)?;
        }
        Ok(())
    }
    fn transmit(&mut self) -> Result<()> {
        let u = &self.ui;
        let file = u.get_page() == 1;
        let entry = if if file {
            u.get_resume_file()
        } else {
            u.get_compress() && u.get_resume_text()
        } {
            let s = u.get_entry();
            if s.is_empty() {
                return Err(invalid("请先填写接收页的断点或补传码"));
            }
            Some(s.to_string())
        } else {
            None
        };
        let task = if file {
            if u.get_path().is_empty() {
                return Err(invalid("请先选择文件"));
            }
            Task::File {
                path: PathBuf::from(u.get_path().as_str()),
                entry,
            }
        } else if u.get_compress() {
            Task::Compressed {
                value: Arc::new(text::crlf(&u.get_draft())),
                entry,
            }
        } else {
            Task::Text(Arc::new(u.get_draft().to_string()))
        };
        self.start(task, None)
    }
    fn adjust(&mut self, op: &str) {
        if let Some(a) = &self.active {
            if op == "pause" {
                // Releasing a pause requires an acknowledged stop and a fresh
                // foreground check on the worker. Never unlock a pending restore.
                if a.state.running && !a.state.show_after_pause {
                    if !a.state.paused {
                        a.control.paused.store(true, SeqCst);
                    } else if a.state.focused {
                        a.control.paused.store(false, SeqCst);
                        a.thread.thread().unpark();
                    }
                }
            } else {
                let old = a.control.rate.load(SeqCst);
                let new = match (old, op) {
                    (0, "slow") => 10000,
                    (0, _) => 0,
                    (_, "slow") => (old / 2).max(1),
                    _ => (old * 2).min(10000),
                };
                a.control.rate.store(new, SeqCst);
                self.ui.set_rate(new.to_string().into());
                preview(&self.ui);
            }
        }
    }
    fn handle(&mut self, event: Event) -> Result<()> {
        let u = &self.ui;
        let (op, id) = match event {
            Event::Drop(p) => {
                if self.active.is_some() {
                    return Err(invalid("请先结束当前任务"));
                }
                if u.get_page() == 1 {
                    return self.file(p);
                }
                match dialog(
                    self.main,
                    "如何处理拖入的文件？\n\n是   打开为文本\n否   按文件发送",
                    MB_YESNOCANCEL | MB_ICONQUESTION,
                ) {
                    IDYES => {
                        self.nav(0)?;
                        return self.start(Task::Load(p), None);
                    }
                    IDNO => return self.file(p),
                    _ => return Ok(()),
                }
            }
            Event::Action(op, id) => (op, id),
        };
        let op = op.as_str();
        if !matches!(
            op,
            "details" | "count" | "recount" | "position" | "search-ready"
        ) {
            self.warn("");
        }
        match op {
            "nav" => self.nav(id)?,
            "speed" => {
                u.set_pref_tab(0);
                self.nav(4)?;
            }
            "reset" => timing(u, &Settings::read(&Ini::default())),
            "preview" => preview(u),
            "apply" => {
                self.save()?;
                self.nav(self.returning_to)?;
                self.status("设置已保存");
            }
            "history" => {
                u.set_tab(id);
                self.nav(3)?;
            }
            "float" => {
                u.set_visible_panel(!u.get_visible_panel());
                self.show_pins = false;
            }
            "pin" => {
                u.set_top(!u.get_top());
                topmost(self.main, u.get_top());
            }
            "paste" => {
                self.replace(&clipboard(self.main)?, true);
            }
            "clear" => {
                self.replace("", false);
            }
            "undo" => {
                if let Some(old) = self.undo.take() {
                    u.set_draft(old);
                    u.set_can_undo(false);
                    self.count();
                }
            }
            "count" if u.get_draft().len() >= 65536 => {
                self.count_timer.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_millis(90),
                    || action("recount", 0),
                );
            }
            "count" | "recount" => self.count(),
            "clip" if self.active.is_none() => {
                self.start(Task::Text(Arc::new(clipboard(self.main)?)), None)?
            }
            "deploy" => self.start(Task::Receiver, None)?,
            "choose" => {
                if let Some(p) = choose(self.main, &self.cfg.dir, "选择文件") {
                    self.file(p)?;
                }
            }
            "open" => {
                if let Some(p) = choose(self.main, &self.cfg.dir, "打开文本文件") {
                    self.start(Task::Load(p), None)?;
                }
            }
            "start" => self.transmit()?,
            "pause" | "slow" | "fast" => self.adjust(op),
            "stop" => self.stop(),
            "hide" => self.hide(),
            "restore" => self.restore(),
            "dismiss" => self.result_until = None,
            "position" => self.panel.reposition(),
            "menu" => panel::menu(self.panel.hwnd),
            "pins" => {
                self.show_pins = !self.show_pins;
            }
            "phrases" => {
                self.restore();
                self.nav(2)?;
            }
            "query" => {
                u.set_number(1);
                self.db.cancel_query();
                if u.get_query().is_empty() {
                    self.refresh()?;
                } else {
                    self.search_timer.start(
                        slint::TimerMode::SingleShot,
                        Duration::from_millis(160),
                        || action("search-ready", 0),
                    );
                }
            }
            "search-ready" => self.refresh()?,
            "mask" if u.get_mask() => self.db.request(Request::Forget)?,
            "page" => {
                u.set_number((u.get_number() + id).max(1));
                self.refresh()?;
            }
            "new" | "bookmark" => {
                u.set_phrase_name("".into());
                u.set_phrase_body(if op == "bookmark" {
                    u.get_draft()
                } else {
                    "".into()
                });
                u.set_editing_id(0);
                self.nav(6)?;
            }
            "save-phrase" => {
                let name = u.get_phrase_name().trim().to_owned();
                let value = u.get_phrase_body().to_string();
                if name.is_empty() || name.contains('\0') || value.is_empty() {
                    return Err(invalid("请填写名称和正文"));
                }
                self.db.request(Request::Save(Record {
                    kind: PHRASE,
                    id: u.get_editing_id(),
                    name,
                    value: Arc::new(value),
                    ..Record::default()
                }))?;
                self.nav(2)?;
            }
            "load" | "edit" | "resend" | "resume" | "verify" => {
                self.show_pins = false;
                self.db.request(Request::Get(id, op.into()))?;
            }
            "star" => self.db.request(Request::Toggle(id))?,
            "delete" if confirm(self.main, "确定删除此条记录吗？此操作无法撤销。") => {
                self.db.request(Request::Delete(id))?
            }
            "purge"
                if confirm(
                    self.main,
                    if self.group() == FILE {
                        "清空全部文件历史？原文件不会被删除。"
                    } else {
                        "清空全部文本历史？此操作无法撤销。"
                    },
                ) =>
            {
                self.db.request(Request::Clear(self.group()))?
            }
            "details" => {
                dialog(self.main, &u.get_warning(), MB_OK | MB_ICONINFORMATION);
            }
            "close" if self.panel.tray || u.get_visible_panel() || self.active.is_some() => {
                self.save()?;
                self.hide();
            }
            "exit" | "close" => {
                self.stop();
                self.quit = true;
            }
            _ => {}
        }
        Ok(())
    }
    fn tick(&mut self) {
        if let Err(e) = self.poll() {
            self.warn(&e.to_string())
        }
        if let Err(e) = self.records() {
            self.warn(&e.to_string())
        }
        while let Some(e) = QUEUE.with_borrow_mut(VecDeque::pop_front) {
            if !self.quit
                && let Err(err) = self.handle(e)
            {
                self.warn(&err.to_string());
            }
        }
        self.panel();
        if self.quit && self.active.is_none() {
            if let Err(e) = self.save()
                && !confirm(self.main, &format!("设置无法保存 · {e}\n仍要退出吗？"))
            {
                self.quit = false;
                self.show();
                return;
            }
            let _ = slint::quit_event_loop();
        }
    }
}
// Some virtual displays immediately wake winit on an empty Windows queue.
// Back off only after repeated empty wakes. This runs on the UI thread only.
struct IdleGuard {
    last: Instant,
    empty: u8,
}
impl slint::winit_030::CustomApplicationHandler for IdleGuard {
    fn about_to_wait(
        &mut self,
        _: &slint::winit_030::winit::event_loop::ActiveEventLoop,
    ) -> slint::winit_030::EventResult {
        let mut msg = MSG::default();
        if self.last.elapsed() < Duration::from_millis(8)
            && unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE) } == 0
        {
            self.empty = self.empty.saturating_add(1);
            if self.empty >= 3 {
                // New input can interrupt this wait. Some virtual displays
                // signal pending input even though the queue remains empty.
                // Keep the original short yield during foreground typing.
                // Polling an additional native message wait here contends
                // with the sender and its target on remote/virtual displays.
                let typing = APP.with(|slot| {
                    slot.try_borrow().is_ok_and(|app| {
                        app.as_ref()
                            .and_then(|a| a.active.as_ref())
                            .is_some_and(|a| a.state.running && !a.state.paused)
                    })
                });
                if typing {
                    thread::sleep(Duration::from_millis(4));
                    self.last = Instant::now();
                    return slint::winit_030::EventResult::Propagate;
                }
                let ms = if self.empty < 6 { 6 } else { 16 };
                let start = Instant::now();
                unsafe {
                    MsgWaitForMultipleObjectsEx(0, null(), ms, QS_ALLINPUT, 0);
                    let remaining =
                        Duration::from_millis(ms.into()).saturating_sub(start.elapsed());
                    if !remaining.is_zero()
                        && PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE) == 0
                    {
                        thread::sleep(remaining);
                    }
                }
            }
        } else {
            self.empty = 0;
        }
        self.last = Instant::now();
        slint::winit_030::EventResult::Propagate
    }
}
fn windows() -> std::result::Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_custom_application_handler(IdleGuard {
            last: Instant::now(),
            empty: 0,
        })
        .select()?;
    let path = std::env::current_exe()?.with_file_name("type-clipboard.ini");
    let ini = Ini::load(&path)?;
    let cfg = Settings::read(&ini);
    let ui = Desk::new()?;
    populate(&ui, &cfg, &ini);
    ui.on_act(|op, id| action(&op, id));
    ui.window().on_close_requested(|| {
        action("close", 0);
        slint::CloseRequestResponse::KeepWindowShown
    });
    ui.show()?;
    // Winit creates the native window after show(), on the first event loop turn.
    let timer = std::rc::Rc::new(slint::Timer::default());
    let startup = std::rc::Rc::downgrade(&timer);
    let started = Instant::now();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(25),
        move || {
            let handle = ui.window().window_handle();
            if let Ok(h) = handle.window_handle()
                && let RawWindowHandle::Win32(window) = h.as_raw()
            {
                match attach(
                    ui.clone_strong(),
                    window.hwnd.get() as HWND,
                    &ini,
                    path.clone(),
                    cfg.clone(),
                ) {
                    Ok(a) => {
                        if let Some(t) = startup.upgrade() {
                            t.stop();
                        }
                        APP.with_borrow_mut(|slot| *slot = Some(a));
                        wake();
                    }
                    Err(e) => {
                        dialog(null_mut(), &e.to_string(), MB_ICONERROR);
                        let _ = slint::quit_event_loop();
                    }
                }
            } else if started.elapsed() > Duration::from_secs(5) {
                dialog(null_mut(), "无法取得 Windows 窗口", MB_ICONERROR);
                let _ = slint::quit_event_loop();
            }
        },
    );
    let result = slint::run_event_loop_until_quit();
    drop(APP.with_borrow_mut(Option::take));
    result?;
    Ok(())
}
impl Drop for App {
    fn drop(&mut self) {
        self.stop();
        if let Some(a) = self.active.take() {
            let _ = a.thread.join();
        }
    }
}
fn attach(ui: Desk, main: HWND, ini: &Ini, path: PathBuf, cfg: Settings) -> Result<App> {
    topmost(main, cfg.top);
    // Winit registers the native OLE drop target. Forward only file drops.
    use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
    ui.window().on_winit_window_event(|_, event| {
        if let WindowEvent::DroppedFile(path) = event {
            push(Event::Drop(path.clone()));
            EventResult::PreventDefault
        } else {
            EventResult::Propagate
        }
    });
    let panel = panel::Panel::create(ini)?;
    let db = Library::open();
    let _ = db.request(Request::Pins);
    let app = App {
        ui,
        main,
        panel,
        db,
        search_timer: slint::Timer::default(),
        count_timer: slint::Timer::default(),
        path,
        cfg,
        active: None,
        pins: vec![],
        show_pins: false,
        undo: None,
        result_until: None,
        returning_to: 0,
        quit: false,
    };
    app.count();
    app.status("倒计时内选中目标 · 建议使用美式英文键盘并关闭 Caps Lock");
    if !app.panel.hotkey {
        app.warn("Ctrl+Alt+V 注册失败，请检查快捷键冲突")
    }
    Ok(app)
}
pub fn run() {
    unsafe {
        let mutex = CreateMutexW(null(), 0, w!("Local\\TypeRelay.Base47.v1"));
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            let old = FindWindowW(PANEL_CLASS, null());
            if !old.is_null() {
                PostMessageW(old, WAKE, 0, 0);
            }
        } else if let Err(e) = windows() {
            dialog(null_mut(), &e.to_string(), MB_ICONERROR);
        }
        if !mutex.is_null() {
            CloseHandle(mutex);
        }
    }
}
