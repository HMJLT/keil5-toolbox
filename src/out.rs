//! 控制台输出层。
//!
//! Windows 的中文环境默认控制台代码页是 936(GBK)，Rust 的 `println!` 输出的是 UTF-8
//! 字节，于是所有中文在 cmd / PowerShell 窗口里都是乱码。
//!
//! 解决办法不是"转码"，而是**绕开代码页**：
//! 当 stdout 是控制台时，直接调 `WriteConsoleW` 把 UTF-16 交给系统渲染，
//! 这样任何一个字符（中文、µ、ᴧ、emoji）都不会被代码页二次解释；
//! 当 stdout 被重定向到文件/管道时，才退回写 UTF-8 字节（重定向后按 UTF-8 读即可）。
//!
//! 另外启动时把控制台代码页也切成 65001，避免"程序输出对了、用户敲进来的路径却乱"的情况。

use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
const STD_ERROR_HANDLE: u32 = -12i32 as u32;
const FILE_TYPE_CHAR: u32 = 2;
const FILE_TYPE_DISK: u32 = 1;
const CP_UTF8: u32 = 65001;
const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

// 重定向到文件时，UTF-8 头一次写出（记事本/Excel 才认得出是 UTF-8）
static BOM_OUT: AtomicBool = AtomicBool::new(false);
static BOM_ERR: AtomicBool = AtomicBool::new(false);

// 控制台是否支持 ANSI 转义（Win10 1511+ 的 conhost / Windows Terminal）
static COLOR: AtomicBool = AtomicBool::new(false);

/// 配色。只用 16 色，任何终端都不会跑偏。
pub const ACCENT: &str = "36"; // 青
pub const OK: &str = "32"; // 绿
pub const WARN: &str = "33"; // 黄
pub const ERR: &str = "31"; // 红
pub const DIM: &str = "90"; // 灰
pub const STRONG: &str = "1;97"; // 加粗亮白

#[link(name = "kernel32")]
extern "system" {
    fn GetStdHandle(which: u32) -> isize;
    fn GetFileType(handle: isize) -> u32;
    fn WriteConsoleW(
        handle: isize,
        buf: *const u16,
        len: u32,
        written: *mut u32,
        reserved: *mut c_void,
    ) -> i32;
    fn SetConsoleOutputCP(cp: u32) -> i32;
    fn SetConsoleCP(cp: u32) -> i32;
    fn GetConsoleMode(handle: isize, mode: *mut u32) -> i32;
    fn SetConsoleMode(handle: isize, mode: u32) -> i32;
}

/// 启动时调用一次：把控制台收发代码页切成 UTF-8，并打开 ANSI 转义。
pub fn init() {
    unsafe {
        SetConsoleOutputCP(CP_UTF8);
        SetConsoleCP(CP_UTF8);
    }
    // 兜底开关：某些终端（第三方终端、SSH、重定向到支持 ANSI 的宿主）SetConsoleMode
    // 会失败但其实吃 ANSI，用 KEILCN_COLOR=1 强制打开
    if std::env::var("KEILCN_COLOR").map(|v| v != "0").unwrap_or(false) {
        COLOR.store(true, Ordering::Relaxed);
    }
    let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if handle == 0 || handle == -1 || unsafe { GetFileType(handle) } != FILE_TYPE_CHAR {
        return;
    }
    let mut mode = 0u32;
    if unsafe { GetConsoleMode(handle, &mut mode) } != 0 {
        // 已经开过就别重复开（管道/旧版 conhost 会失败，失败就退回无色）
        if unsafe { SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) } != 0 {
            COLOR.store(true, Ordering::Relaxed);
        }
    }
}

/// 当前控制台是否吃 ANSI 颜色
pub fn color_on() -> bool {
    COLOR.load(Ordering::Relaxed)
}

/// 上色。终端不支持时原样返回，宽度不受影响。
pub fn paint(code: &str, s: &str) -> String {
    if color_on() {
        format!("\x1b[{}m{}\x1b[0m", code, s)
    } else {
        s.to_string()
    }
}

/// 往控制台写 Unicode；不是控制台（重定向/管道）时返回 false，让调用方走字节流。
fn console_write(which: u32, s: &str) -> bool {
    let handle = unsafe { GetStdHandle(which) };
    if handle == 0 || handle == -1 {
        return false;
    }
    if unsafe { GetFileType(handle) } != FILE_TYPE_CHAR {
        return false;
    }
    // 控制台按 CRLF 断行最稳（与 conhost / Windows Terminal / conpty 都兼容）
    let units: Vec<u16> = s
        .replace('\n', "\r\n")
        .encode_utf16()
        .collect();
    let mut off = 0usize;
    while off < units.len() {
        let take = (units.len() - off).min(2048);
        let mut written = 0u32;
        let ok = unsafe {
            WriteConsoleW(
                handle,
                units[off..].as_ptr(),
                take as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || written == 0 {
            return false;
        }
        off += written as usize;
    }
    true
}

pub fn emit(s: &str) {
    emit_on(STD_OUTPUT_HANDLE, s, &BOM_OUT, false);
}

pub fn emit_err(s: &str) {
    emit_on(STD_ERROR_HANDLE, s, &BOM_ERR, true);
}

fn emit_on(which: u32, s: &str, bom: &AtomicBool, is_err: bool) {
    if console_write(which, s) {
        return;
    }
    // 非控制台：可能是管道，也可能是 `> out.txt`。指向磁盘文件时补一个 UTF-8 BOM，
    // 否则 Windows 记事本 / Excel 打开会按 ANSI 解释，中文又变乱码。
    let handle = unsafe { GetStdHandle(which) };
    let to_disk = handle != 0
        && handle != -1
        && unsafe { GetFileType(handle) } == FILE_TYPE_DISK;
    let mut buf: Vec<u8> = Vec::with_capacity(s.len() + 3);
    if to_disk && !bom.swap(true, Ordering::Relaxed) {
        buf.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    buf.extend_from_slice(s.as_bytes());
    if is_err {
        let err = std::io::stderr();
        let mut lock = err.lock();
        let _ = lock.write_all(&buf);
        let _ = lock.flush();
    } else {
        let out = std::io::stdout();
        let mut lock = out.lock();
        let _ = lock.write_all(&buf);
        let _ = lock.flush();
    }
}

/// 显示宽度：CJK / 全角字符算 2 列，其余算 1 列。用于让表格在不乱码的同时对齐。
pub fn dwidth(s: &str) -> usize {
    s.chars()
        .map(|c| {
            let u = c as u32;
            let wide = matches!(u,
                0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF
                | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6
                | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF);
            if wide { 2 } else { 1 }
        })
        .sum()
}

/// 按显示宽度右侧补空格
pub fn pad(s: &str, width: usize) -> String {
    let w = dwidth(s);
    if w >= width {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(width - w))
    }
}

/// 按显示宽度左侧补空格（右对齐数字）
pub fn pad_left(s: &str, width: usize) -> String {
    let w = dwidth(s);
    if w >= width {
        s.to_string()
    } else {
        format!("{}{}", " ".repeat(width - w), s)
    }
}

/// 把从注册表读到的原始 UTF-16 名字变成可读文本：
/// 无法解码的码元（例如 µ 被中文代码页转换后留下的残码）用 `?` 标出，
/// 而不是让它破坏整行输出。
pub fn safe_name(units: &[u16]) -> String {
    let mut out = String::new();
    for chunk in char::decode_utf16(units.iter().copied()) {
        match chunk {
            Ok('\u{fffd}') => out.push('?'),
            Ok(c) if c.is_control() => out.push('?'),
            Ok(c) => out.push(c),
            Err(_) => out.push('?'),
        }
    }
    out
}

/// 原始键名的"可核对面"写法：解不出来的码元直接标成 <U+FFFD> / <U+XXXX>，
/// 而不是含糊地打一个问号。
pub fn escape_name(units: &[u16]) -> String {
    let mut out = String::new();
    for chunk in char::decode_utf16(units.iter().copied()) {
        match chunk {
            Ok('\u{fffd}') => out.push_str("<U+FFFD>"),
            Ok(c) if c.is_control() => out.push_str(&format!("<U+{:04X}>", c as u32)),
            Ok(c) if c == 'µ' => out.push('µ'),
            Ok(c) if (c as u32) < 0x80 => out.push(c),
            Ok(c) => out.push_str(&format!("{}(U+{:04X})", c, c as u32)),
            Err(_) => out.push_str("<bad>"),
        }
    }
    out
}

/// 把注册表里的产品根键名变成"人看得懂"的形式。
///
/// µVision 在中文代码页下会把 `µVision5` 里的 `µ`(0xB5) 和后面的 `V` 一起按 GBK 解释，
/// 于是键名实际存成了 `礦ision5` 这种样子。显示时统一还原成 `µVision5`，
/// 同时把原始名字一并返回，方便核对。
pub fn pretty_root(units: &[u16]) -> (String, String) {
    let raw = safe_name(units);
    // 首字符被吃掉了，只留下 "ision5"
    if raw.len() >= 6 && raw[raw.len() - 6..].eq_ignore_ascii_case("ision5") {
        let tail = &raw[raw.len() - 6..];
        return (format!("µV{}", tail), raw);
    }
    (raw.clone(), raw)
}

#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {{ $crate::out::emit(&format!($($arg)*)); }};
}

#[macro_export]
macro_rules! sayln {
    ($($arg:tt)*) => {{ $crate::out::emit(&format!("{}\n", format!($($arg)*))); }};
}

#[macro_export]
macro_rules! sayeln {
    ($($arg:tt)*) => {{ $crate::out::emit_err(&format!("{}\n", format!($($arg)*))); }};
}