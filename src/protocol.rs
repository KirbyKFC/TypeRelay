//! Base47 v1. Cache one aligned page so small repairs can skip unrelated data.
use crate::invalid;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Result, Seek, SeekFrom},
    path::Path,
};

pub const ALPHABET: &[u8; 47] = b"0123456789abcdefghijklmnopqrstuvwxyz`-=[]\\;',./";
const PAGE: usize = 65536;
const ENCODED: usize = PAGE / 2 * 3;
const BLOCK: usize = 4096;
const OVERHEAD: usize = 46;
const MAX: usize = 9_999_999_999;

fn hex(input: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut result = String::with_capacity(input.len() * 2);
    for &x in input {
        result.push(DIGITS[(x >> 4) as usize] as char);
        result.push(DIGITS[(x & 15) as usize] as char);
    }
    result
}

pub fn encode(bytes: &[u8], output: &mut Vec<u8>) {
    output.clear();
    output.reserve((bytes.len() * 3).div_ceil(2));
    let (groups, tail) = bytes.as_chunks::<2>();
    for pair in groups {
        let n = usize::from(u16::from_be_bytes([pair[0], pair[1]]));
        output.extend_from_slice(&[ALPHABET[n / 2209], ALPHABET[n / 47 % 47], ALPHABET[n % 47]]);
    }
    if let [last] = tail {
        let n = *last as usize;
        output.extend_from_slice(&[ALPHABET[n / 47], ALPHABET[n % 47]]);
    }
}

pub fn decode(text: &[u8]) -> Result<Vec<u8>> {
    let mut lut = [u8::MAX; 256];
    for (i, &d) in ALPHABET.iter().enumerate() {
        lut[d as usize] = i as u8;
    }
    let mut output = Vec::with_capacity(text.len() / 3 * 2 + 1);
    for digits in text.chunks(3) {
        let mut value = 0usize;
        for &d in digits {
            let v = lut[d as usize];
            if v == u8::MAX {
                return Err(invalid("无效的 Base47 字符"));
            }
            value = value * 47 + v as usize;
        }
        match digits.len() {
            3 if value <= 65535 => output.extend_from_slice(&(value as u16).to_be_bytes()),
            2 if value <= 255 => output.push(value as u8),
            _ => return Err(invalid("无效的 Base47 数值或长度")),
        }
    }
    Ok(output)
}

#[derive(Debug)]
pub enum Request<'a> {
    Plain,
    Resume {
        entry: &'a str,
        upper: Option<usize>,
    },
    Frames,
    Repair(&'a str),
}

#[derive(Debug)]
pub struct Plan {
    key: String,
    ranges: Vec<(usize, usize)>,
    start: usize,
    count: usize,
}
impl Plan {
    pub fn framed(&self) -> bool {
        !self.ranges.is_empty()
    }
    pub fn start(&self) -> usize {
        self.start
    }
    pub fn count(&self) -> usize {
        self.count
    }
}

fn integer(value: &str, width: usize) -> Result<usize> {
    if value.len() > width || !value.bytes().all(|c| c.is_ascii_digit()) {
        return Err(invalid("十进制数字格式错误"));
    }
    value.parse().map_err(|_| invalid("请输入数字"))
}

fn ranges(code: &str, tag: &str, blocks: usize) -> Result<Vec<(usize, usize)>> {
    let (given, list) = code
        .trim()
        .split_once(':')
        .ok_or_else(|| invalid("请输入标签:块号"))?;
    if !given.eq_ignore_ascii_case(tag) {
        return Err(invalid("补传标签与文件不符"));
    }
    let number = |s: &str| {
        if s.starts_with('0') {
            Err(invalid("块号不能以 0 开头"))
        } else {
            integer(s, 6)
        }
    };
    let mut prev = 0;
    let mut result = Vec::new();
    for item in list.split(',') {
        let (a, b) = item.split_once('-').unwrap_or((item, item));
        let (a, b) = (number(a)?, number(b)?);
        if a <= prev || a > b || b > blocks {
            return Err(invalid("块号重复、倒序、乱序或越界"));
        }
        result.push((a, b));
        prev = b;
    }
    Ok(result)
}

pub struct Packet<R> {
    input: R,
    name: String,
    bytes: usize,
    sha: String,
    key: String,
    prefix: Vec<u8>,
    length: usize,
    hashes: Vec<[u8; 32]>,
    raw: Vec<u8>,
    digits: Vec<u8>,
    loaded: Option<usize>,
}

impl Packet<File> {
    pub fn open(path: &Path, check: impl FnMut() -> Result<()>) -> Result<Self> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("文件名无效"))?;
        let mut options = OpenOptions::new();
        options.read(true);
        // Keep the same handle through confirmation and transmission. Deny writers and deletion.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1);
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid("请选择普通文件"));
        }
        Self::new(name, file, check)
    }
}

impl<R: Read + Seek> Packet<R> {
    pub fn new(name: &str, mut input: R, mut check: impl FnMut() -> Result<()>) -> Result<Self> {
        if name.is_empty()
            || name.len() > 9999
            || name.ends_with(['.', ' '])
            || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            || name.chars().any(|c| c < ' ')
        {
            return Err(invalid("文件名或名称长度不符合接收页要求"));
        }
        let bytes =
            usize::try_from(input.seek(SeekFrom::End(0))?).map_err(|_| invalid("文件过大"))?;
        if bytes > MAX {
            return Err(invalid("文件长度超过十位"));
        }
        input.rewind()?;
        let mut raw = vec![0; PAGE];
        let mut hashes = Vec::with_capacity(bytes.div_ceil(PAGE));
        let mut file_sha = Sha256::new();
        for offset in (0..bytes).step_by(PAGE) {
            check()?;
            let page = &mut raw[..PAGE.min(bytes - offset)];
            // read_exact retains odd short reads. Only the very last page may end with a singleton.
            input.read_exact(page)?;
            file_sha.update(&*page);
            hashes.push(Sha256::digest(&*page).into());
        }
        if input.read(&mut [0])? != 0 {
            return Err(invalid("摘要计算期间文件变长"));
        }
        let sha = hex(&file_sha.finalize());
        let head = format!(
            "b471{bytes:010}{:04}{sha}{}",
            name.len(),
            hex(name.as_bytes())
        );
        let key = hex(&Sha256::digest(&head));
        let prefix = (head + &key).into_bytes();
        let length = prefix.len() + (bytes * 3).div_ceil(2);
        Ok(Self {
            input,
            name: name.into(),
            bytes,
            sha,
            key,
            prefix,
            length,
            hashes,
            raw,
            digits: Vec::with_capacity(ENCODED),
            loaded: None,
        })
    }
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    pub fn sha(&self) -> &str {
        &self.sha
    }
    pub fn length(&self) -> usize {
        self.length
    }

    /// Packet offsets are ASCII byte offsets, including the complete header.
    fn append(&mut self, mut at: usize, end: usize, out: &mut Vec<u8>) -> Result<()> {
        if at < self.prefix.len() {
            let stop = end.min(self.prefix.len());
            out.extend_from_slice(&self.prefix[at..stop]);
            at = stop;
        }
        while at < end {
            let relative = at - self.prefix.len();
            let (index, offset) = (relative / ENCODED, relative % ENCODED);
            if self.loaded != Some(index) {
                let pos = index * PAGE;
                let buf = &mut self.raw[..PAGE.min(self.bytes - pos)];
                self.input.seek(SeekFrom::Start(pos as u64))?;
                self.input.read_exact(buf)?;
                if Sha256::digest(&*buf)[..] != self.hashes[index] {
                    return Err(invalid("原文件内容已变化，已停止"));
                }
                encode(buf, &mut self.digits);
                self.loaded = Some(index);
            }
            let n = (end - at).min(self.digits.len() - offset);
            out.extend_from_slice(&self.digits[offset..offset + n]);
            at += n;
        }
        Ok(())
    }
    pub fn plan(&mut self, request: Request<'_>) -> Result<Plan> {
        let mut plan = Plan {
            key: self.key.clone(),
            start: 0,
            count: self.length,
            ranges: Vec::new(),
        };
        match request {
            Request::Plain => {}
            Request::Resume { entry, upper } => {
                let (n, tail) = entry
                    .split_once(':')
                    .ok_or_else(|| invalid("请输入实收数:末尾字符"))?;
                let n = integer(n, 10)?;
                let upper = upper.ok_or_else(|| invalid("未找到同一文件的续传记录"))?;
                if n == self.length {
                    return Err(invalid("数量已收齐，请点 Verify 核验文件"));
                }
                if !(8..=32).contains(&tail.len())
                    || !tail.is_ascii()
                    || n < tail.len()
                    || n > upper
                    || n > self.length
                {
                    return Err(invalid("实收数超出范围，或末尾不是 8–32 个字符"));
                }
                let mut suffix = Vec::new();
                self.append(n - tail.len(), n, &mut suffix)?;
                if suffix != tail.as_bytes() {
                    return Err(invalid("末尾与原包不匹配，请检查漏字"));
                }
                plan.start = n;
                plan.count -= n;
            }
            Request::Frames | Request::Repair(_) => {
                let blocks = self.length.div_ceil(BLOCK);
                if blocks > 999999 {
                    return Err(invalid("分块数量超过 999999"));
                }
                plan.ranges = match request {
                    Request::Repair(code) => ranges(code, &self.key[..10], blocks)?,
                    _ => vec![(1, blocks)],
                };
                plan.count = plan
                    .ranges
                    .iter()
                    .map(|&(a, b)| {
                        (b * BLOCK).min(self.length) - (a - 1) * BLOCK + (b - a + 1) * OVERHEAD
                    })
                    .sum();
            }
        }
        Ok(plan)
    }
    pub fn stream(&mut self, plan: &Plan, mut emit: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        if self.key != plan.key {
            return Err(invalid("计划与文件不匹配"));
        }
        self.loaded = None;
        let mut chunk = Vec::with_capacity(BLOCK + OVERHEAD);
        if plan.framed() {
            for &(first, last) in &plan.ranges {
                for j in first..=last {
                    let h = format!("{:010}{j:06}{}", self.length, &self.key[..10]);
                    chunk.clear();
                    chunk.extend_from_slice(b"zzzx");
                    chunk.extend_from_slice(h.as_bytes());
                    chunk.resize(OVERHEAD, 0);
                    self.append((j - 1) * BLOCK, (j * BLOCK).min(self.length), &mut chunk)?;
                    let digest = Sha256::new()
                        .chain_update(h)
                        .chain_update(&chunk[OVERHEAD..])
                        .finalize();
                    chunk[30..OVERHEAD].copy_from_slice(hex(&digest[..8]).as_bytes());
                    emit(&chunk)?;
                }
            }
        } else {
            for at in (plan.start..self.length).step_by(BLOCK) {
                chunk.clear();
                self.append(at, (at + BLOCK).min(self.length), &mut chunk)?;
                emit(&chunk)?;
            }
        }
        if self.input.seek(SeekFrom::End(0))? != self.bytes as u64 {
            return Err(invalid("原文件长度发生变化"));
        }
        Ok(())
    }
}
