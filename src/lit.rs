//! `.rdata` 里的**窄字节**界面字面量定点改写。
//!
//! 为什么单独一层：µVision 的窗口标题、状态栏、停靠窗格标题、告警正文
//! 不是资源，而是编译进 `.rdata` 的普通 C 字符串（`char[]`，程序用 `*A` 版 API）。
//! 这些只能按字节改，而且**必须逐条白名单**——早先做过一次"整段 .rdata 按字典扫"，
//! 结果把工程 XML 读取用的字面量也译了，µVision 读 `.uvprojx` 直接报错。
//!
//! 规则（写死在代码里，不靠调用方自觉）：
//! 1. 只认 `dict/lit.tsv` 里显式列出的整条字符串，不做模糊匹配；
//! 2. 只命中**被 NUL 完整包住**的独立 C 字符串（前一个字节是 0/节首，后一个字节是 0）；
//! 3. 只允许落在 `.rdata` / `.data` 节内；
//! 4. 新串的 GBK 字节数必须 ≤ 原槽位，短了用 0 填满，文件长度与节结构一个字节都不动。

use crate::pe::Pe;

#[derive(Clone, Debug)]
pub struct LitHit {
    pub off: usize,
    /// 原串字节数（不含结尾 NUL）
    pub slot: usize,
    pub from: String,
    pub to: String,
    /// true = UTF-16LE 宽串（程序内部按 wchar 存、输出时逐字符截断成窄字节）
    pub wide: bool,
}

/// 打包进二进制里的默认清单；exe 同目录有 `lit.tsv` 时以文件为准
const EMBEDDED: &str = include_str!("../dict/lit.tsv");

pub fn table() -> Vec<(String, String, String)> {
    let mut s = EMBEDDED.to_string();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("lit.tsv");
            if let Ok(t) = std::fs::read_to_string(&p) {
                s.push_str(&t);
            }
        }
    }
    let mut v = Vec::new();
    for line in s.lines() {
        let line = line.trim_start_matches('\u{feff}');
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let mut it = line.split('\t');
        let a = it.next().unwrap_or("");
        let b = it.next().unwrap_or("");
        let mode = it.next().unwrap_or("").trim();
        // TSV 里写不下换行，用字面 \n 代替
        let unesc = |s: &str| s.replace("\\n", "\n");
        if !a.is_empty() && !b.trim().is_empty() {
            v.push((unesc(a), unesc(b), mode.to_string()));
        }
    }
    v
}

/// 把原文按 Latin-1/CP1252 低区转成字节（µ 之类的单字节字符原样保留）
fn narrow(s: &str) -> Option<Vec<u8>> {
    let mut v = Vec::with_capacity(s.len());
    for c in s.chars() {
        let u = c as u32;
        if u > 0xFF {
            return None;
        }
        v.push(u as u8);
    }
    Some(v)
}

fn sec_name_of(pe: &Pe, off: usize) -> Option<&str> {
    pe.sections
        .iter()
        .find(|s| {
            off >= s.raw_ptr as usize && off < s.raw_ptr as usize + s.raw_size as usize
        })
        .map(|s| s.name.as_str())
}

pub fn plan(pe: &Pe) -> Vec<LitHit> {
    let data = &pe.data;
    let mut out: Vec<LitHit> = Vec::new();
    for (from0, to, mode) in table() {
        let sub = mode == "sub";
        let any_sec = mode == "any";
        let wide = from0.starts_with("w:");
        let from = if wide { from0[2..].to_string() } else { from0 };
        // 编码原文：窄串按 Latin-1 单字节，宽串按 UTF-16LE
        let pat: Vec<u8> = if wide {
            from.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
        } else {
            match narrow(&from) {
                Some(v) => v,
                None => continue,
            }
        };
        // 编码译文：窄串走 GBK（程序按 936 解释），宽串走 UTF-16LE
        let new: Vec<u8> = if wide {
            to.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
        } else {
            match crate::gbk::to_gbk(&to) {
                Some(v) => v,
                None => continue,
            }
        };
        if (sub || wide) && new.len() != pat.len() {
            continue; // 子串内 / 宽串替换必须等长，否则会把后面的文字顶掉
        }
        if new.len() > pat.len() {
            continue;
        }
        let free = sub || wide;
        let mut i = 0usize;
        while i + pat.len() <= data.len() {
            if &data[i..i + pat.len()] != pat.as_slice() {
                i += 1;
                continue;
            }
            let before_ok = free || i == 0 || data[i - 1] == 0;
            let after_ok = free || (i + pat.len() < data.len() && data[i + pat.len()] == 0);
            if before_ok && after_ok {
                if let Some(name) = sec_name_of(pe, i) {
                    if any_sec || name == ".rdata" || name == ".data" || name == ".data1" {
                        out.push(LitHit {
                            off: i,
                            slot: pat.len(),
                            from: from.clone(),
                            to: to.clone(),
                            wide,
                        });
                    }
                }
            }
            i += pat.len();
        }
    }
    out.sort_by_key(|h| h.off);
    out.dedup_by_key(|h| h.off);
    out
}

/// 把一条命中写进目标缓冲区（等长覆盖，短了补 0）
pub fn write_one(buf: &mut [u8], h: &LitHit) -> bool {
    let new: Vec<u8> = if h.wide {
        h.to.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    } else {
        match crate::gbk::to_gbk(&h.to) {
            Some(v) => v,
            None => return false,
        }
    };
    if new.len() > h.slot || h.off + h.slot > buf.len() {
        return false;
    }
    let end = h.off + h.slot;
    buf[h.off..end].fill(0);
    buf[h.off..h.off + new.len()].copy_from_slice(&new);
    true
}