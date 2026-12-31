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

#[derive(Clone, Debug)]
pub struct Settings {
    pub countdown: u32,
    pub delay: u32,
    pub hold: u32,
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
        Self {
            countdown: num("countdown", 3, 0, 30),
            delay: num("delay", 0, 0, 1000),
            hold: num("modDelay", 0, 0, 500),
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
            ("delay", self.delay),
            ("modDelay", self.hold),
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
        ini.set("input", "mode", text::MODES[usize::from(!self.scan)]);
        ini.set("input", "newline", text::LINES[self.newline]);
        ini.set("input", "encoding", text::ENCODINGS[self.encoding]);
        ini.set("window", "top", self.top as u8);
        ini.set("window", "lastDir", &self.dir);
    }
}
