use crate::{invalid, protocol::Packet};
use encoding_rs::GBK;
use flate2::{Compression, GzBuilder};
use std::{
    borrow::Cow,
    io::{Cursor, Result, Write},
};

pub const ENCODINGS: [&str; 3] = ["自动", "UTF-8", "GBK"];
pub const LINES: [&str; 3] = ["Enter", "Shift+Enter", "不发送换行"];
pub const MODES: [&str; 2] = ["扫描码（远程桌面）", "Unicode（本机窗口）"];

/// A standard gzip file keeps older Base47 receivers usable. The fixed comment
/// identifies a text preview. Leave the timestamp at zero for resume and repair.
pub fn compressed_packet(
    value: &str,
    mut check: impl FnMut() -> Result<()>,
) -> Result<Packet<Cursor<Vec<u8>>>> {
    if value.is_empty() {
        return Err(invalid("请先输入要压缩的文本"));
    }
    if value.len() > 16 * 1024 * 1024 {
        return Err(invalid("文本的 UTF-8 大小超过 16 MiB，请改用文件传输"));
    }
    if value.contains('\0') {
        return Err(invalid("文本含空字符，请改用文件传输"));
    }
    let mut gzip = GzBuilder::new()
        .comment("TR1")
        .write(Vec::new(), Compression::default());
    for chunk in value.as_bytes().chunks(65536) {
        check()?;
        gzip.write_all(chunk)?;
    }
    Packet::new("TypeRelay.txt.gz", Cursor::new(gzip.finish()?), check)
}

pub fn normalize(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut pieces = s.split('\r');
    out.push_str(pieces.next().unwrap_or_default());
    for part in pieces {
        out.push('\n');
        out.push_str(part.strip_prefix('\n').unwrap_or(part));
    }
    out
}
pub fn crlf(s: &str) -> String {
    if s.contains('\r') {
        normalize(s).replace('\n', "\r\n")
    } else {
        s.replace('\n', "\r\n")
    }
}

fn utf16(data: &[u8], le: bool) -> Result<String> {
    if !data.len().is_multiple_of(2) {
        return Err(invalid("UTF-16 字节数为奇数"));
    }
    let units = data.as_chunks::<2>().0.iter().map(|c| {
        if le {
            u16::from_le_bytes([c[0], c[1]])
        } else {
            u16::from_be_bytes([c[0], c[1]])
        }
    });
    char::decode_utf16(units)
        .collect::<std::result::Result<String, _>>()
        .map_err(|_| invalid("UTF-16 编码无效"))
}
fn read(data: &[u8], mode: usize) -> Result<String> {
    if mode == 0 {
        if let Some(d) = data.strip_prefix(&[255, 254]) {
            return utf16(d, true);
        }
        if let Some(d) = data.strip_prefix(&[254, 255]) {
            return utf16(d, false);
        }
        // A BOM-less UTF-16 text containing ASCII often has NULs on just one side.
        if data.len() >= 2 && data.len().is_multiple_of(2) && data.contains(&0) {
            let even = data.iter().step_by(2).filter(|&&b| b == 0).count();
            let odd = data.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
            if odd != even {
                return utf16(data, odd > even);
            }
        }
    }
    if mode != 2 {
        let raw = data.strip_prefix(&[239, 187, 191]).unwrap_or(data);
        if let Ok(s) = std::str::from_utf8(raw) {
            return Ok(s.to_owned());
        }
        if mode == 1 || raw.len() != data.len() {
            return Err(invalid("UTF-8 编码无效"));
        }
    }
    GBK.decode_without_bom_handling_and_without_replacement(data)
        .map(|s| s.into_owned())
        .ok_or_else(|| invalid("GBK 编码无效，请核对文件编码"))
}
pub fn decode(data: &[u8], mode: usize) -> Result<String> {
    let s = read(data, mode)?;
    if s.contains('\0') {
        return Err(invalid("含 NUL 的内容请使用文件模式"));
    }
    Ok(s)
}
pub fn prepare(s: &str, newline: usize, spaces: bool) -> String {
    prepared(s, newline, spaces).into_owned()
}
/// Direct typing usually needs no changes to the immutable history snapshot.
pub fn prepared(s: &str, newline: usize, spaces: bool) -> Cow<'_, str> {
    if !s.contains('\r') && (newline != 2 || !s.contains('\n')) && (!spaces || !s.contains('\t')) {
        return Cow::Borrowed(s);
    }
    let mut text = normalize(s);
    if newline == 2 {
        text.retain(|c| c != '\n')
    }
    if spaces {
        text = text.replace('\t', "    ")
    }
    Cow::Owned(text)
}

/// Printable US keyboard characters plus the two supported control keys.
pub fn scan_char(ch: char) -> bool {
    matches!(ch, ' '..='~' | '\n' | '\t')
}

pub fn needs_unicode(text: &str) -> bool {
    !text.chars().all(scan_char)
}

// In protocol alphabet order. Physical set-1 positions also distinguish US from alternative layouts.
pub const SHIFTED: &[u8; 47] = b")!@#$%^&*(ABCDEFGHIJKLMNOPQRSTUVWXYZ~_+{}|:\"<>?";
pub const US_CODES: [u8; 47] = [
    11, 2, 3, 4, 5, 6, 7, 8, 9, 10, 30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25,
    16, 19, 31, 20, 22, 47, 17, 45, 21, 44, 41, 12, 13, 26, 27, 43, 39, 40, 51, 52, 53,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transformations_preserve_original() {
        let source = "中文🙂\nSecond line";
        assert!(matches!(prepared(source, 0, true), Cow::Borrowed(_)));
        for value in ["", "\r\n", "\r\r\n\r", "a\r\nb\rc\n\t中文🙂", source] {
            let lf = value.replace("\r\n", "\n").replace('\r', "\n");
            assert_eq!(normalize(value), lf);
            assert_eq!(crlf(value), lf.replace('\n', "\r\n"));
            assert_eq!(
                prepare(value, 2, true),
                lf.replace('\n', "").replace('\t', "    ")
            );
        }
        let mut filtered = prepared(source, 0, false);
        filtered.to_mut().retain(scan_char);
        assert_eq!(filtered, "\nSecond line");
        assert_eq!(source, "中文🙂\nSecond line");
    }
}
