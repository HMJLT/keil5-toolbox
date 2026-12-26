//! MCP 请求日志：每次工具调用记一行，用来事后定位"AI 到底做了什么"。
//!
//! 只记工具名、成败、耗时、返回字节数和 project/file 这类关键路径参数，
//! 不落源码正文，也不上传到任何地方。日志与配置文件同目录（mcp.log），
//! 超过 2 MB 自动滚成 mcp.log.1。
use crate::mcp::{s_arg, J};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

const LIMIT: u64 = 2 * 1024 * 1024;

#[repr(C)]
struct LocalTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut LocalTime);
}

fn stamp() -> String {
    let mut t = LocalTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut t) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

pub fn path() -> PathBuf {
    crate::config::Config::path()
        .parent()
        .map(|d| d.join("mcp.log"))
        .unwrap_or_else(|| PathBuf::from("mcp.log"))
}

fn brief(args: &J) -> String {
    let mut parts = Vec::new();
    for key in ["project", "file", "target", "pattern", "name"] {
        let v = s_arg(args, key);
        if v.is_empty() {
            continue;
        }
        let one = v.replace(['\r', '\n'], " ");
        let cut: String = one.chars().take(140).collect();
        parts.push(format!("{key}={cut}"));
    }
    parts.join(" ")
}

pub fn record(tool: &str, args: &J, ok: bool, bytes: usize, ms: u128) {
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::metadata(&p).map(|m| m.len() > LIMIT).unwrap_or(false) {
        let _ = fs::rename(&p, p.with_extension("log.1"));
    }
    let mut line = format!(
        "{}  {:<14}  {:<3}  {:>6}ms  {:>7}B",
        stamp(),
        tool,
        if ok { "ok" } else { "err" },
        ms,
        bytes
    );
    let extra = brief(args);
    if !extra.is_empty() {
        line.push_str("  ");
        line.push_str(&extra);
    }
    line.push_str("\r\n");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn tool_requests(a: &J) -> Result<String, String> {
    let p = path();
    if !p.exists() {
        return Ok(format!("还没有请求日志：{}（调用任意工具后自动生成）", p.display()));
    }
    let text = crate::enc::read_text(&p).map_err(|e| format!("读取日志失败：{e}"))?;
    let filter = s_arg(a, "tool");
    let limit = {
        let n = crate::mcp::i_arg(a, "limit", 60);
        n.clamp(1, 2000) as usize
    };
    let mut rows: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| filter.is_empty() || l.contains(&filter))
        .collect();
    let total = rows.len();
    if rows.len() > limit {
        rows = rows[rows.len() - limit..].to_vec();
    }
    let mut o = vec![format!(
        "请求日志 {}（共 {} 条，显示最近 {} 条）",
        p.display(),
        total,
        rows.len()
    )];
    o.extend(rows.iter().map(|s| s.to_string()));
    Ok(o.join("\n"))
}