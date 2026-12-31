//! Update only recognized entries and preserve unknown lines, sections and progress.
use crate::text;
use std::{
    fs,
    io::{ErrorKind, Result},
    path::Path,
};

#[derive(Default, Debug)]
pub struct Ini(Vec<String>);

impl Ini {
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(b) => Ok(Self(
                text::decode(&b, 0)?.lines().map(str::to_owned).collect(),
            )),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    fn locate(&self, section: &str, key: &str) -> (bool, usize) {
        let mut active = false;
        for (i, line) in self.0.iter().enumerate() {
            let s = line.trim();
            if s.starts_with('[') && s.ends_with(']') {
                if active {
                    return (false, i);
                }
                active = s[1..s.len() - 1].trim().eq_ignore_ascii_case(section);
            } else if active
                && s.split_once('=')
                    .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            {
                return (true, i);
            }
        }
        (false, if active { self.0.len() } else { usize::MAX })
    }
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        let (found, i) = self.locate(section, key);
        if !found {
            return None;
        }
        self.0[i].split_once('=').map(|(_, v)| v.trim())
    }
    pub fn set(&mut self, section: &str, key: &str, value: impl std::fmt::Display) {
        let (found, i) = self.locate(section, key);
        let line = format!("{key}={value}");
        if found {
            self.0[i] = line
        } else if i == usize::MAX {
            self.0.push(format!("[{section}]"));
            self.0.push(line)
        } else {
            self.0.insert(i, line)
        }
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("ini.tmp");
        let data = ("\u{feff}".to_owned() + &self.0.join("\r\n") + "\r\n")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        fs::write(&tmp, data)?;
        fs::rename(tmp, path)
    }
    pub fn upper(&self, key: &str) -> Option<usize> {
        self.get("base47v1", key)?.parse().ok()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum TimerMode {
    #[default]
    Auto,
    Standard,
    Sleep,
}
impl TimerMode {
    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::Standard,
            2 => Self::Sleep,
            _ => Self::Auto,
        }
    }
}

/// Manual delays are stored in 100 ns units. The INI and UI use decimal
/// milliseconds, including whole numbers from older versions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Delay(u32);

impl Delay {
    pub fn parse_ms(value: &str, max_ms: u32) -> Option<Self> {
        let value = value.trim();
        let (ms, fraction) = value.split_once('.').unwrap_or((value, ""));
        if (ms.is_empty() && fraction.is_empty())
            || fraction.len() > 4
            || !ms
                .bytes()
                .chain(fraction.bytes())
                .all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let ms = if ms.is_empty() {
            0
        } else {
            ms.parse::<u32>().ok()?
        };
        let part = fraction
            .bytes()
            .fold(0u32, |n, b| n * 10 + u32::from(b - b'0'));
        let units = ms
            .checked_mul(10_000)?
            .checked_add(part * 10u32.pow(4 - fraction.len() as u32))?;
        (units <= max_ms.checked_mul(10_000)?).then_some(Self(units))
    }

    pub fn ticks(self, freq: i64) -> i64 {
        (freq * i64::from(self.0) + 9_999_999) / 10_000_000
    }
}

impl std::fmt::Display for Delay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", f64::from(self.0) / 10_000.0)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub countdown: u32,
    pub auto_delay: bool,
    pub timer: TimerMode,
    pub delay: Delay,
    pub hold: Delay,
    pub batch: u32,
    pub rate: u32,
    pub threshold: u32,
    pub scan: bool,
    pub newline: usize,
    pub encoding: usize,
    pub spaces: bool,
    pub hide: bool,
    pub confirm: bool,
    pub top: bool,
    pub frames: bool,
    pub dir: String,
}
impl Settings {
    pub fn read(ini: &Ini) -> Self {
        let get = |key| ini.get("input", key);
        let num = |key, default: u32, lo, hi| {
            get(key)
                .and_then(|s| s.parse().ok())
                .unwrap_or(default)
                .clamp(lo, hi)
        };
        let index =
            |key, items: &[&str]| items.iter().position(|s| Some(*s) == get(key)).unwrap_or(0);
        let read_delay = |key, max| {
            get(key)
                .and_then(|value| Delay::parse_ms(value, max))
                .unwrap_or_else(|| Delay(num(key, 0, 0, max) * 10_000))
        };
        let delay = read_delay("delay", 1000);
        let hold = read_delay("modDelay", 500);
        Self {
            countdown: num("countdown", 3, 0, 30),
            // Older versions had only manual delays. Keep nonzero overrides.
            auto_delay: match get("autoDelay") {
                Some("1") => true,
                Some("0") => false,
                _ => delay == Delay::default() && hold == Delay::default(),
            },
            timer: TimerMode::from_index(num("timerMode", 0, 0, u32::MAX)),
            delay,
            hold,
            batch: num("batch", 16, 1, 64),
            rate: num("rate47", 500, 0, 10000),
            threshold: num("confirmOver", 1000, 1, 1000000),
            scan: index("mode", &text::MODES) == 0,
            newline: index("newline", &text::LINES),
            encoding: index("encoding", &text::ENCODINGS),
            spaces: get("tabSpaces") == Some("1"),
            hide: get("hide") != Some("0"),
            confirm: get("confirm") != Some("0"),
            top: ini.get("window", "top") == Some("1"),
            frames: get("frames") == Some("1"),
            dir: ini.get("window", "lastDir").unwrap_or(".").into(),
        }
    }
    pub fn store(&self, ini: &mut Ini) {
        for (key, n) in [
            ("countdown", self.countdown),
            ("autoDelay", self.auto_delay as u32),
            ("timerMode", self.timer as u32),
            ("batch", self.batch),
            ("rate47", self.rate),
            ("confirmOver", self.threshold),
            ("tabSpaces", self.spaces as u32),
            ("hide", self.hide as u32),
            ("confirm", self.confirm as u32),
            ("frames", self.frames as u32),
        ] {
            ini.set("input", key, n)
        }
        ini.set("input", "delay", self.delay);
        ini.set("input", "modDelay", self.hold);
        ini.set("input", "mode", text::MODES[usize::from(!self.scan)]);
        ini.set("input", "newline", text::LINES[self.newline]);
        ini.set("input", "encoding", text::ENCODINGS[self.encoding]);
        ini.set("window", "top", self.top as u8);
        ini.set("window", "lastDir", &self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_delays_round_trip_without_millisecond_truncation() {
        let mut ini = Ini::default();
        ini.set("input", "delay", ".5");
        ini.set("input", "modDelay", "0.0625");
        let cfg = Settings::read(&ini);
        assert!(!cfg.auto_delay);
        assert_eq!(cfg.delay.ticks(10_000_000), 5000);
        assert_eq!(cfg.hold.ticks(10_000_000), 625);
        assert_eq!(cfg.hold.ticks(1_000_000), 63);
        cfg.store(&mut ini);
        assert_eq!(ini.get("input", "delay"), Some("0.5"));
        assert_eq!(ini.get("input", "modDelay"), Some("0.0625"));
        for bad in [
            "",
            ".",
            "-1",
            "1.2.3",
            "1e2",
            "0.00001",
            "500.0001",
            "999999999",
        ] {
            assert!(Delay::parse_ms(bad, 500).is_none());
        }
    }

    #[test]
    fn migrate_manual_delays_and_preserve_them_in_auto_mode() {
        let mut ini = Ini::default();
        assert!(Settings::read(&ini).auto_delay);
        ini.set("input", "modDelay", 3);
        assert!(!Settings::read(&ini).auto_delay);
        ini.set("input", "delay", 7);
        ini.set("input", "modDelay", 0);
        ini.set("input", "timerMode", 999);
        let mut cfg = Settings::read(&ini);
        assert!(!cfg.auto_delay);
        assert_eq!(cfg.timer, TimerMode::Auto);
        cfg.auto_delay = true;
        cfg.timer = TimerMode::Standard;
        cfg.store(&mut ini);
        let read = Settings::read(&ini);
        assert!(read.auto_delay);
        assert_eq!(read.delay.to_string(), "7");
        assert_eq!(read.timer, TimerMode::Standard);
    }
}
