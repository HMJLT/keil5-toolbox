//! 界面层：把控制台当画布用，但只依赖 ASCII + 少量装饰字符，
//! 保证在 cmd / Windows Terminal / 中文点阵字体下都不会错位。
//!
//! 原则：
//! - 颜色只加在**已经算好宽度**的纯文本两侧，不参与对齐计算；
//! - 装饰字符（`▍` `●` `○` `✓` `!`）一律出现在行首或行内独立位置，不参与右对齐；
//! - 所有终端不支持颜色时自动退化，排版不变。

use crate::out::{self, dwidth};

/// 内容宽度（显示列）。80 列窗口里左右各留 17 列，稳。
pub const W: usize = 46;

pub fn banner(ver: &str) {
    out::emit("\n");
    let title = "Keil µVision 5 · 界面汉化";
    let left = 2 + 2 + dwidth(title); // 两个前导空格 + "▍ " + 标题
    let gap = if W + 2 > left { W + 2 - left } else { 1 };
    out::emit(&format!(
        "  {} {}{}{}\n",
        out::paint(out::ACCENT, "▍"),
        out::paint(out::STRONG, title),
        " ".repeat(gap),
        out::paint(out::DIM, &format!("{} · by humu", ver))
    ));
    out::emit(&format!(
        "  {} {}\n",
        out::paint(out::ACCENT, "▍"),
        out::paint(out::DIM, "只改 UV4.exe · 快捷方式不用动 · 随时可还原")
    ));
}

pub fn rule() {
    out::emit(&format!("  {}\n", out::paint(out::DIM, &"-".repeat(W))));
}

/// 键值行：缩进与菜单项对齐，键固定 6 显示列（3 个汉字）。
pub fn kv(key: &str, value: &str) {
    out::emit(&format!(
        "  {}{}  {}\n",
        out::paint(out::DIM, key),
        " ".repeat(6usize.saturating_sub(dwidth(key))),
        value
    ));
}

pub fn blank() {
    out::emit("\n");
}

/// 清屏回到左上角。终端不支持 ANSI 时不动（避免输出一堆怪字符）。
pub fn clear() {
    if out::color_on() {
        out::emit("\x1b[2J\x1b[3J\x1b[H");
    }
}

/// 状态点：绿=好，黄=待处理，灰=关/未知
pub fn dot(level: u8, text: &str) -> String {
    match level {
        0 => format!("{} {}", out::paint(out::OK, "●"), text),
        1 => format!("{} {}", out::paint(out::WARN, "●"), text),
        _ => format!("{} {}", out::paint(out::DIM, "○"), text),
    }
}

/// 单个菜单项
pub fn opt(key: &str, label: &str) -> String {
    format!(
        "  {} {}",
        out::paint(out::ACCENT, &format!("[{}]", key)),
        label
    )
}

/// 两列菜单项，`width` 是整行显示宽度（含前导两空格）
pub fn opt2(key: &str, label: &str, width: usize) -> String {
    let plain = format!("[{}] {}", key, label);
    let mut s = opt(key, label);
    let used = 2 + dwidth(&plain);
    if used < width {
        s.push_str(&" ".repeat(width - used));
    }
    s
}

/// 步骤行：`  ✓ 文字`，`ok=false` 时用黄色感叹号
pub fn step(ok: bool, label: &str, note: &str) {
    let mark = if ok {
        out::paint(out::OK, "✓")
    } else {
        out::paint(out::WARN, "!")
    };
    let note = if note.is_empty() {
        String::new()
    } else {
        format!("  {}", out::paint(out::DIM, note))
    };
    out::emit(&format!("  {} {}{}\n", mark, label, note));
}

/// 提示行（青色小箭头）
pub fn tip(s: &str) {
    out::emit(&format!(
        "  {} {}\n",
        out::paint(out::ACCENT, "→"),
        out::paint(out::DIM, s)
    ));
}

pub fn warn(s: &str) {
    out::emit(&format!("  {} {}\n", out::paint(out::WARN, "!"), s));
}

pub fn error(s: &str) {
    out::emit(&format!("  {} {}\n", out::paint(out::ERR, "×"), s));
}

pub fn ok_line(s: &str) {
    out::emit(&format!("  {} {}\n", out::paint(out::OK, "✓"), s));
}