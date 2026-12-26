//! 文本读入层：不管你的字典/排除清单是用什么编码存的，都能读对。
//!
//! 中文 Windows 上记事本默认会存成 ANSI（= GBK/936），而 `std::fs::read_to_string`
//! 只认 UTF-8，直接读会报 `stream did not contain valid UTF-8`，用户看到的却是
//! "字典读不到"——这是最容易踩的编码坑。这里按 BOM → UTF-8 → UTF-16 → GBK(936)
//! 的顺序探测，GBK 走 Windows 自带的 `MultiByteToWideChar`，不需要第三方 crate。

use std::io;
use std::path::Path;

const CP_GBK: u32 = 936;
const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;

#[link(name = "kernel32")]
extern "system" {
    fn MultiByteToWideChar(
        cp: u32,
        flags: u32,
        s: *const u8,
        len: i32,
        out: *mut u16,
        out_len: i32,
    ) -> i32;
}

fn from_utf16le(bytes: &[u8]) -> Option<String> {
    let body = &bytes[2..];
    if body.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

fn from_utf16be(bytes: &[u8]) -> Option<String> {
    let body = &bytes[2..];
    if body.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

/// GBK / GB18030(936) 字节 → String
fn from_gbk(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    let n = unsafe {
        MultiByteToWideChar(
            CP_GBK,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        )
    };
    if n <= 0 {
        return None;
    }
    let mut buf = vec![0u16; n as usize];
    let got = unsafe {
        MultiByteToWideChar(
            CP_GBK,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            bytes.len() as i32,
            buf.as_mut_ptr(),
            n,
        )
    };
    if got <= 0 {
        return None;
    }
    buf.truncate(got as usize);
    String::from_utf16(&buf).ok()
}

/// 猜测编码并解码；全部失败时按"逐字节替换"退化为 UTF-8（不 panic、不丢内容）
pub fn decode(bytes: &[u8]) -> String {
    // 1) BOM 优先
    if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        if let Ok(s) = std::str::from_utf8(&bytes[3..]) {
            return s.to_string();
        }
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        if let Some(s) = from_utf16le(bytes) {
            return s;
        }
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        if let Some(s) = from_utf16be(bytes) {
            return s;
        }
    }
    // 2) 纯 UTF-8（含无 BOM 的）
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.trim_start_matches('\u{feff}').to_string();
    }
    // 3) GBK 兜底
    if let Some(s) = from_gbk(bytes) {
        return s;
    }
    // 4) 彻底认不出来：保留可读部分，坏字节变 '?'
    String::from_utf8_lossy(bytes).into_owned()
}

/// 读一个文本文件，自动处理 UTF-8 / UTF-8 BOM / UTF-16 / GBK
pub fn read_text(path: &Path) -> io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(decode(&bytes))
}

/// 写源文件时必须无损。带 BOM 的文件一旦解码失败就拒绝，不能猜测另一种编码。
#[derive(Clone, Copy)]
pub(crate) enum SourceEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Gbk,
}

impl SourceEncoding {
    pub(crate) fn read(bytes: &[u8]) -> Option<(Self, String)> {
        let (enc, text) = if let Some(body) = bytes.strip_prefix(b"\xef\xbb\xbf") {
            (Self::Utf8Bom, std::str::from_utf8(body).ok()?.to_owned())
        } else if bytes.starts_with(b"\xff\xfe") {
            (Self::Utf16Le, from_utf16le(bytes)?)
        } else if bytes.starts_with(b"\xfe\xff") {
            (Self::Utf16Be, from_utf16be(bytes)?)
        } else if let Ok(text) = std::str::from_utf8(bytes) {
            (Self::Utf8, text.to_owned())
        } else {
            (Self::Gbk, from_gbk(bytes)?)
        };
        if text.contains('\0') || enc.encode(&text)? != bytes {
            return None;
        }
        Some((enc, text))
    }

    pub(crate) fn encode(self, text: &str) -> Option<Vec<u8>> {
        let bytes = match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf8Bom => [b"\xef\xbb\xbf", text.as_bytes()].concat(),
            Self::Utf16Le | Self::Utf16Be => std::iter::once(0xfeff)
                .chain(text.encode_utf16())
                .flat_map(|c| {
                    if matches!(self, Self::Utf16Le) {
                        c.to_le_bytes()
                    } else {
                        c.to_be_bytes()
                    }
                })
                .collect(),
            Self::Gbk if text.is_empty() => Vec::new(),
            Self::Gbk => {
                // CP936 的 best-fit 可能悄悄替换字符，必须逐字回读。
                let bytes = crate::gbk::to_gbk(text)?;
                if from_gbk(&bytes)? != text {
                    return None;
                }
                bytes
            }
        };
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn utf8_and_bom() {
        assert_eq!(decode("保存".as_bytes()), "保存");
        let mut b = vec![0xEF, 0xBB, 0xBF];
        b.extend_from_slice("保存(&S)".as_bytes());
        assert_eq!(decode(&b), "保存(&S)");
    }

    #[test]
    fn gbk_fallback() {
        // "保存" 的 GBK 编码
        let gbk = [0xB1u8, 0xA3, 0xB4, 0xE6];
        assert_eq!(decode(&gbk), "保存");
    }

    #[test]
    fn utf16le_bom() {
        let b = [0xFFu8, 0xFE, 0xDD, 0x4F, 0x58, 0x5B];
        assert_eq!(decode(&b), "保存");
    }
}
