use super::{
    input::{Keyboard, cancelled, starting_keys},
    timer::{Timer, ticks},
};
use std::{
    fs,
    io::{Read, Result, Seek},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::Ordering::SeqCst,
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use typerelay::{
    invalid,
    pacing::{Control, Pacer, State, batch_size},
    protocol::{Packet, Request},
    settings::{Ini, Settings},
    text,
};

const RECEIVER: &str = include_str!(concat!(env!("OUT_DIR"), "/rx47.html"));

pub enum Task {
    Text(Arc<String>),
    Receiver,
    Compressed {
        value: Arc<String>,
        entry: Option<String>,
    },
    File {
        path: PathBuf,
        entry: Option<String>,
    },
    Load(PathBuf),
}
pub enum TextChoice {
    Unicode,
    Skip,
    Cancel,
}
pub enum Notice {
    Confirm(String, Sender<bool>),
    ChooseText {
        total: usize,
        remaining: usize,
        reply: Sender<TextChoice>,
    },
    Loaded(String),
    TextMode {
        scan: bool,
        skipped: usize,
    },
    Countdown(String),
    Status(String),
    State {
        paused: bool,
        focused: bool,
    },
    Outcome {
        sent: usize,
        total: usize,
        complete: bool,
    },
    Done(String),
}
pub struct Job {
    pub settings: Settings,
    pub path: PathBuf,
    pub control: Arc<Control>,
    pub tx: super::UiSender<Notice>,
}
impl Job {
    pub fn run(self, task: Task) {
        let result = self
            .execute(task)
            .unwrap_or_else(|e| format!("已停止 · {e}"));
        let _ = self.tx.send(Notice::Done(result));
    }
    fn ask<T>(&self, request: impl FnOnce(Sender<T>) -> Notice) -> Result<T> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(request(tx))
            .map_err(|_| invalid("窗口已关闭"))?;
        loop {
            cancelled(&self.control)?;
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(choice) => return Ok(choice),
                Err(RecvTimeoutError::Timeout) => {}
                _ => return Err(invalid("未确认发送")),
            }
        }
    }
    fn confirm(&self, message: String) -> Result<()> {
        if self.ask(|tx| Notice::Confirm(message, tx))? {
            Ok(())
        } else {
            Err(invalid("未确认发送"))
        }
    }
    fn begin(&self, total: usize, scan: bool, base: usize, target: &str) -> Result<Run<'_>> {
        let ms = (self.settings.countdown * 1000).max(350);
        let mut last = None;
        let mut due = Instant::now() + Duration::from_millis(ms as u64);
        loop {
            cancelled(&self.control)?;
            let remain = due.saturating_duration_since(Instant::now());
            let held = starting_keys();
            if remain.is_zero() && !held {
                break;
            }
            if held && remain.is_zero() {
                due = Instant::now() + Duration::from_millis(100)
            }
            let seconds = remain.as_millis().div_ceil(1000);
            if last != Some((seconds, held)) {
                last = Some((seconds, held));
                let msg = if held {
                    "请松开快捷键或鼠标".into()
                } else if scan {
                    format!(
                        "{seconds} 秒后开始 · 请点击{target} · 建议使用英文半角、美式键位 · Esc 取消"
                    )
                } else {
                    format!("{seconds} 秒后开始 · 请点击{target} · Esc 取消")
                };
                let _ = self.tx.send(Notice::Countdown(msg));
            }
            thread::sleep(Duration::from_millis(10));
        }
        let keyboard = Keyboard::new(scan)?;
        keyboard.target.check(&self.control)?;
        let timer = Timer::new(self.settings.timer);
        let clock = Pacer::new(timer.freq);
        let key_delay = if self.settings.auto_delay {
            0
        } else {
            self.settings.delay.ticks(timer.freq)
        };
        let start = Instant::now();
        let _ = self.tx.send(Notice::Status(format!(
            "本机 {base} / {} · 正在输入",
            base + total
        )));
        Ok(Run {
            job: self,
            keyboard,
            clock,
            timer,
            start,
            total,
            base,
            position: 0,
            last: start,
            previous: 0,
            key_delay,
            extra_delay: 0,
            last_state: None,
        })
    }
    fn execute(&self, task: Task) -> Result<String> {
        let cfg = &self.settings;
        if let Task::Load(path) = task {
            let mut buf = Vec::new();
            let mut file = fs::File::open(path)?;
            let mut part = vec![0; 65536];
            loop {
                cancelled(&self.control)?;
                let n = std::io::Read::read(&mut file, &mut part)?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&part[..n]);
            }
            let value = text::decode(&buf, cfg.encoding)?;
            let _ = self.tx.send(Notice::Loaded(value));
            return Ok("已打开文本文件".into());
        }

        match task {
            Task::Load(_) => unreachable!(),
            Task::Text(value) => {
                let mut value = text::prepared(&value, cfg.newline, cfg.spaces);
                let mut count = value.chars().count();
                if count == 0 {
                    return Err(invalid("没有可输入的文本"));
                }
                let mut scan = cfg.scan;
                let mut skipped = 0;
                if text::needs_unicode(&value) {
                    let remaining = value.chars().filter(|&ch| text::scan_char(ch)).count();
                    match self.ask(|reply| Notice::ChooseText {
                        total: count,
                        remaining,
                        reply,
                    })? {
                        TextChoice::Unicode => scan = false,
                        TextChoice::Skip => {
                            if remaining == 0 {
                                return Err(invalid("忽略特殊字符后没有可输入的内容"));
                            }
                            value.to_mut().retain(text::scan_char);
                            skipped = count - remaining;
                            count = remaining;
                        }
                        TextChoice::Cancel => return Err(invalid("已取消本次输入，原文已保留")),
                    }
                }
                if cfg.confirm && count > cfg.threshold as usize {
                    self.confirm(format!(
                        "即将输入 {count} 个字符。请确认目标可以接收这些内容。"
                    ))?
                }
                if value.ends_with('\n') {
                    self.confirm("文本以换行结尾，可能提交消息或执行命令。继续发送吗？".into())?;
                }
                let _ = self.tx.send(Notice::TextMode { scan, skipped });
                let run = self.begin(count, scan, 0, "目标输入框")?;
                let hint = if skipped > 0 {
                    format!("已忽略 {skipped} 个特殊字符，请核对")
                } else {
                    "请核对目标内容".into()
                };
                Ok(run.text(&value, cfg.newline == 1, &hint))
            }
            Task::Receiver => {
                // Type the page verbatim into a blank editor, before a receiver exists.
                let run = self.begin(RECEIVER.len(), cfg.scan, 0, "目标端的空白记事本")?;
                Ok(run.text(RECEIVER, false, "请另存为 rx47.html，再用浏览器打开"))
            }
            Task::File { path, entry } => {
                let packet = Packet::open(&path, || cancelled(&self.control))?;
                self.send_packet(packet, entry, &mut Ini::load(&self.path)?, None)
            }
            Task::Compressed { value, entry } => {
                let packet = text::compressed_packet(&value, || cancelled(&self.control))?;
                let bytes = value.len();
                drop(value);
                self.send_packet(packet, entry, &mut Ini::load(&self.path)?, Some(bytes))
            }
        }
    }

    fn send_packet<R: Read + Seek>(
        &self,
        mut packet: Packet<R>,
        entry: Option<String>,
        ini: &mut Ini,
        text_bytes: Option<usize>,
    ) -> Result<String> {
        let cfg = &self.settings;
        let request = match (cfg.frames, entry.as_deref()) {
            (false, None) => Request::Plain,
            (false, Some(entry)) => Request::Resume {
                entry,
                upper: ini.upper(packet.key()),
            },
            (true, None) => Request::Frames,
            (true, Some(code)) => Request::Repair(code),
        };
        let plan = packet.plan(request)?;
        let mode = match (cfg.frames, entry.is_some()) {
            (false, false) => "普通包 · 使用空白接收页，重置本次传输进度".into(),
            (false, true) => {
                format!("普通续传 · 末尾匹配，从第 {} 个字符开始", plan.start() + 1)
            }
            (true, false) => "分块校验 · 使用空白接收页".into(),
            (true, true) => "分块补传 · 追加到原接收页，请勿 Reset".into(),
        };
        let (description, hint) = if let Some(bytes) = text_bytes {
            (
                format!(
                    "压缩文本 · UTF-8 {bytes} 字节 → gzip {} 字节\n请使用新版 rx47.html，原样保留换行和 Tab。",
                    packet.bytes()
                ),
                "核对 PASS 后复制或保存 TXT，未校验请点 Verify",
            )
        } else {
            (
                format!("{}  ·  {} 字节", packet.name(), packet.bytes()),
                "核对文件名与 SHA-256，未校验请点 Verify",
            )
        };
        self.confirm(format!(
            "{description}\nSHA-256\n{}\n\n{mode}\n扫描码 · 本次发送 {} 个字符，末尾自动发送 End 键校验\n建议两端使用英文半角和美式键位，请关闭 Caps Lock。\n\n开始倒计时吗？",
            packet.sha(), plan.count()
        ))?;
        let mut run = self.begin(plan.count(), true, plan.start(), "网页接收区")?;
        let key = packet.key().to_owned();
        let mut save = Checkpoint {
            path: &self.path,
            ini,
            key: (!plan.framed()).then_some(&key),
            base: plan.start(),
            upper: 0,
        };
        let result = packet.stream(&plan, |data| run.bytes(data, &mut save));
        if let Err(e) = save.write(run.position) {
            return Err(std::io::Error::other(format!(
                "{} · 保存进度失败 {e}",
                run.summary(result, "请核对")
            )));
        }
        // Only a complete transfer gets a terminator. Keep the marker outside the
        // byte stream and checkpoint so that old receivers can still resume.
        let hint = if result.is_ok() && run.position == run.total && run.end_packet().is_err() {
            "结束键发送失败，请在接收页手动点 Verify"
        } else {
            hint
        };
        Ok(run.summary(result, hint))
    }
}
struct Checkpoint<'a> {
    path: &'a Path,
    ini: &'a mut Ini,
    key: Option<&'a str>,
    base: usize,
    upper: usize,
}
impl Checkpoint<'_> {
    fn write(&mut self, n: usize) -> Result<()> {
        if let Some(key) = self.key {
            self.ini.set("base47v1", key, self.base + n);
            self.ini.save(self.path)?;
        }
        self.upper = n;
        Ok(())
    }
}

struct Run<'a> {
    job: &'a Job,
    keyboard: Keyboard,
    timer: Timer,
    clock: Pacer,
    start: Instant,
    last: Instant,
    total: usize,
    base: usize,
    position: usize,
    previous: usize,
    key_delay: i64,
    extra_delay: i64,
    last_state: Option<(bool, bool)>,
}
impl Run<'_> {
    fn after(&mut self) {
        self.extra_delay = if self.key_delay == 0 {
            0
        } else {
            ticks() + self.key_delay
        };
    }
    fn progress(&mut self, paused: bool, rate: u32, force: bool) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64();
        if dt < 0.25 && !force {
            return;
        }
        let current = (self.position - self.previous) as f64 / dt.max(0.001);
        let avg = self.position as f64 / now.duration_since(self.start).as_secs_f64();
        let eta = if paused || current == 0.0 {
            "—".into()
        } else {
            let seconds = ((self.total - self.position) as f64 / current).ceil() as u64;
            format!(
                "{}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        };
        let state = if paused {
            "暂停 · 核对位置后继续".into()
        } else if rate == 0 {
            "全速".into()
        } else {
            format!("目标 {rate} 字/秒")
        };
        let _ = self.job.tx.send(Notice::Status(format!(
            "本机 {} / {}  ·  当前 {current:.0}  平均 {avg:.0} 字/秒  ·  剩余 {eta}  ·  {state}",
            self.base + self.position,
            self.base + self.total
        )));
        self.last = now;
        self.previous = self.position;
    }
    fn ready(&mut self, single: bool) -> Result<(usize, i64)> {
        let c = &self.job.control;
        loop {
            // Input methods perform the final foreground check at submission.
            // Poll here only while parked or about to resume.
            let focused = if c.paused.load(SeqCst) || self.last_state.is_some_and(|(p, _)| p) {
                self.keyboard.target.focused(c)?
            } else {
                // synchronize() polls Esc before contacting the target, and
                // focused() polls again before submission. Avoid a third poll.
                true
            };
            if !focused {
                c.paused.store(true, SeqCst);
            }
            let paused = !focused || c.check(true)? == State::Paused;
            let changed = self.last_state != Some((paused, focused));
            if changed {
                self.last_state = Some((paused, focused));
                let _ = self.job.tx.send(Notice::State { paused, focused });
            }
            let rate = c.rate.load(SeqCst);
            if !paused || changed {
                self.progress(paused, rate, changed);
            }
            if paused {
                self.clock.reset();
                // Stop and resume unpark the worker immediately. Only passive
                // focus updates need periodic checks while no input is sent.
                thread::park_timeout(Duration::from_millis(80));
                continue;
            }
            let now = ticks();
            let left = self.clock.remaining(now, rate).max(self.extra_delay - now);
            if left > 0 {
                // Long delays must remain interruptible between timer slices.
                if left >= self.timer.freq / 100 {
                    cancelled(c)?;
                }
                self.timer.wait(left);
                continue;
            }
            let cap = batch_size(self.job.settings.batch, rate, single);
            if single {
                self.clock.sent(now, 1)
            }
            return Ok((cap, now));
        }
    }
    fn text(mut self, value: &str, shift_enter: bool, hint: &str) -> String {
        let mut fallback = false;
        let result = value.chars().try_for_each(|ch| {
            loop {
                self.ready(true)?;
                // Pacer already schedules successive key starts including fractional
                // ticks. Never add another full period after releasing the key.
                let shift_ticks = if self.job.settings.auto_delay {
                    self.clock.shift_ticks()
                } else {
                    self.job.settings.hold.ticks(self.timer.freq)
                };
                let result = self.keyboard.character(
                    ch,
                    shift_enter,
                    shift_ticks,
                    &self.timer,
                    &self.job.control,
                );
                match result {
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                    r => {
                        fallback |= r?;
                        break;
                    }
                }
            }
            self.position += 1;
            self.after();
            Ok(())
        });
        let hint = if fallback {
            "部分字符使用了 Unicode，请核对"
        } else {
            hint
        };
        self.summary(result, hint)
    }

    fn bytes(&mut self, mut data: &[u8], save: &mut Checkpoint<'_>) -> Result<()> {
        // Base47 uses only unshifted keys. Only a manual post-key delay
        // requires individual submissions.
        let single = self.key_delay != 0;
        while !data.is_empty() {
            if save.key.is_some() && self.position == save.upper {
                save.write((self.position + 8192).min(self.total))?;
            }
            let (cap, now) = self.ready(single)?;
            let mut n = data.len().min(cap);
            if save.key.is_some() {
                n = n.min(save.upper - self.position)
            }
            let result = if single {
                self.keyboard
                    .character(data[0] as char, false, 0, &self.timer, &self.job.control)
                    .map(|_| self.position += 1)
            } else {
                self.keyboard
                    .batch(&data[..n], &self.job.control, &mut self.position)
            };
            if let Err(e) = result {
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    continue;
                }
                return Err(e);
            }
            if !single {
                self.clock.sent(now, n);
            }
            data = &data[n..];
            self.after();
        }
        Ok(())
    }
    fn end_packet(&mut self) -> Result<()> {
        self.ready(true)?;
        self.keyboard.end_packet(&self.job.control)
    }

    fn summary(&self, result: Result<()>, hint: &str) -> String {
        let _ = self.job.tx.send(Notice::Outcome {
            sent: self.position,
            total: self.total,
            complete: result.is_ok() && self.position == self.total,
        });
        let avg = self.position as f64 / self.start.elapsed().as_secs_f64().max(0.001);
        let message = match result {
            Ok(()) => hint.into(),
            Err(e) => format!("中断 · {e}，请核对接收进度"),
        };
        format!(
            "本机已发 {} / {} · 平均 {avg:.0} 字/秒 · {message}",
            self.base + self.position,
            self.base + self.total
        )
    }
}
