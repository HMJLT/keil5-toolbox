//! MCP（Model Context Protocol）stdio 服务：把 Keil MDK 的编译 / 烧录 / 调试能力
//! 暴露成 AI 可直接调用的工具，实现「改代码 → 编译 → 读错误 → 再改 → 烧录」闭环。
//!
//! 二次开发自 https://github.com/ZMC1011/dsh-keil-mcp (MIT, Copyright (c) 2026 ZMC1011)
//! 改动：纯 Rust 零依赖重写、去掉 pyOCD 依赖、补 armclang `#20` 诊断格式、工具名统一 keil_*。
//!
//! 用法：`Keil5Toolbox.exe mcp`，由 MCP 客户端以管道方式拉起（stdin/stdout 传 JSON-RPC）。

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const UV4_DEFAULT: &str = r"C:\Keil_v5\UV4\UV4.exe";
pub(crate) const BUILD_LOG: &str = "keil_build.log";
const FLASH_LOG: &str = "keil_flash.log";
const NO_WINDOW: u32 = 0x0800_0000;

// ============================================================ 极简 JSON

#[derive(Debug, Clone)]
pub enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub fn get(&self, k: &str) -> Option<&J> {
        match self {
            J::Obj(m) => m.iter().find(|(kk, _)| kk == k).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &str {
        match self {
            J::Str(s) => s,
            _ => "",
        }
    }
    pub fn as_bool(&self) -> bool {
        match self {
            J::Bool(b) => *b,
            J::Str(s) => s == "true" || s == "1" || s == "yes",
            J::Num(n) => *n != 0.0,
            _ => false,
        }
    }
    pub fn as_i64(&self) -> i64 {
        match self {
            J::Num(n) => *n as i64,
            J::Str(s) => s.trim().parse().unwrap_or(0),
            _ => 0,
        }
    }
    pub fn to_json(&self) -> String {
        let mut o = String::new();
        self.write(&mut o);
        o
    }
    fn write(&self, o: &mut String) {
        match self {
            J::Null => o.push_str("null"),
            J::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            J::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    o.push_str(&format!("{}", *n as i64))
                } else {
                    o.push_str(&format!("{}", n))
                }
            }
            J::Str(s) => esc(s, o),
            J::Arr(v) => {
                o.push('[');
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        o.push(',');
                    }
                    x.write(o);
                }
                o.push(']');
            }
            J::Obj(m) => {
                o.push('{');
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        o.push(',');
                    }
                    esc(k, o);
                    o.push(':');
                    v.write(o);
                }
                o.push('}');
            }
        }
    }
}

fn esc(s: &str, o: &mut String) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Parser { b: s.as_bytes(), i: 0 }
    }
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }
    fn peek(&self) -> u8 {
        if self.i < self.b.len() {
            self.b[self.i]
        } else {
            0
        }
    }
    fn parse(&mut self) -> Option<J> {
        self.ws();
        match self.peek() {
            b'{' => self.obj(),
            b'[' => self.arr(),
            b'"' => self.string().map(J::Str),
            b't' => self.lit("true", J::Bool(true)),
            b'f' => self.lit("false", J::Bool(false)),
            b'n' => self.lit("null", J::Null),
            b'-' | b'0'..=b'9' => self.num(),
            _ => None,
        }
    }
    fn lit(&mut self, s: &str, v: J) -> Option<J> {
        if self.b[self.i..].starts_with(s.as_bytes()) {
            self.i += s.len();
            Some(v)
        } else {
            None
        }
    }
    fn num(&mut self) -> Option<J> {
        let st = self.i;
        while self.i < self.b.len()
            && matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        {
            self.i += 1;
        }
        String::from_utf8_lossy(&self.b[st..self.i]).parse().ok().map(J::Num)
    }
    fn string(&mut self) -> Option<String> {
        if self.peek() != b'"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'"' => return Some(out),
                b'\\' => {
                    let e = self.peek();
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let h = if self.i + 4 <= self.b.len() {
                                String::from_utf8_lossy(&self.b[self.i..self.i + 4]).to_string()
                            } else {
                                String::new()
                            };
                            self.i += 4;
                            if let Ok(n) = u32::from_str_radix(&h, 16) {
                                if let Some(ch) = char::from_u32(n) {
                                    out.push(ch);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                _ => {
                    // UTF-8 多字节：整段拷贝
                    let start = self.i - 1;
                    let len = utf8_len(c);
                    self.i = (start + len).min(self.b.len());
                    out.push_str(&String::from_utf8_lossy(&self.b[start..self.i]));
                }
            }
        }
        Some(out)
    }
    fn arr(&mut self) -> Option<J> {
        self.i += 1;
        let mut v = Vec::new();
        loop {
            self.ws();
            if self.peek() == b']' {
                self.i += 1;
                return Some(J::Arr(v));
            }
            if self.i >= self.b.len() {
                return Some(J::Arr(v));
            }
            v.push(self.parse()?);
            self.ws();
            if self.peek() == b',' {
                self.i += 1;
            }
        }
    }
    fn obj(&mut self) -> Option<J> {
        self.i += 1;
        let mut m = Vec::new();
        loop {
            self.ws();
            if self.peek() == b'}' {
                self.i += 1;
                return Some(J::Obj(m));
            }
            if self.i >= self.b.len() {
                return Some(J::Obj(m));
            }
            let k = self.string()?;
            self.ws();
            if self.peek() == b':' {
                self.i += 1;
            }
            let v = self.parse()?;
            m.push((k, v));
            self.ws();
            if self.peek() == b',' {
                self.i += 1;
            }
        }
    }
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else if b >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

pub fn parse_json(s: &str) -> Option<J> {
    Parser::new(s).parse()
}

// ============================================================ 参数与路径

pub(crate) fn s_arg(a: &J, k: &str) -> String {
    a.get(k).map(|v| v.as_str().to_string()).unwrap_or_default()
}
pub(crate) fn i_arg(a: &J, k: &str, def: i64) -> i64 {
    match a.get(k) {
        Some(v) => {
            let n = v.as_i64();
            if n == 0 {
                def
            } else {
                n
            }
        }
        None => def,
    }
}
fn b_arg(a: &J, k: &str) -> bool {
    a.get(k).map(|v| v.as_bool()).unwrap_or(false)
}

pub fn uv4_path() -> Result<PathBuf, String> {
    for key in ["KEIL_UV4", "UV4_PATH"] {
        if let Ok(v) = std::env::var(key) {
            let p = PathBuf::from(v.trim());
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    let p = PathBuf::from(UV4_DEFAULT);
    if p.is_file() {
        return Ok(p);
    }
    // 退一步：本工具自己就在 Keil_v5 里？扫盘交给 main 的 detect_target
    Err(format!("找不到 UV4.exe（默认 {}），请设 KEIL_UV4 环境变量", UV4_DEFAULT))
}

pub(crate) fn find_project(a: &J) -> Result<PathBuf, String> {
    let explicit = s_arg(a, "project");
    if !explicit.is_empty() {
        let p = PathBuf::from(&explicit);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("工程不存在：{}", explicit));
    }
    if let Ok(v) = std::env::var("KEIL_PROJECT") {
        let p = PathBuf::from(v.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    // 当前目录往上找
    let mut dir = std::env::current_dir().map_err(|e| e.to_string())?;
    loop {
        if let Some(hit) = scan_uvprojx(&dir) {
            return Ok(hit);
        }
        if !dir.pop() {
            break;
        }
    }
    Err("附近找不到 .uvprojx，请传 project 参数或设 KEIL_PROJECT 环境变量".into())
}

fn scan_uvprojx(dir: &Path) -> Option<PathBuf> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut best: Option<PathBuf> = None;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map(|x| x.eq_ignore_ascii_case("uvprojx")).unwrap_or(false) {
            best = Some(p);
            break;
        }
        if p.is_dir() && best.is_none() {
            if let Ok(sub) = std::fs::read_dir(&p) {
                for e2 in sub.flatten() {
                    let q = e2.path();
                    if q.extension().map(|x| x.eq_ignore_ascii_case("uvprojx")).unwrap_or(false) {
                        return Some(q);
                    }
                }
            }
        }
    }
    best
}

/// 读文件：先当 UTF-8，失败按 GBK 粗解（只取 ASCII 结构，中文可能变成替换符）
pub(crate) fn read_lossy(p: &Path) -> String {
    let raw = std::fs::read(p).unwrap_or_default();
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let mut s = String::new();
        let mut i = 2;
        while i + 1 < raw.len() {
            let u = u16::from_le_bytes([raw[i], raw[i + 1]]);
            s.push(char::from_u32(u as u32).unwrap_or('\u{fffd}'));
            i += 2;
        }
        return s;
    }
    match std::str::from_utf8(&raw) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(&raw).to_string(),
    }
}

// ============================================================ .uvprojx 解析

pub struct Project {
    pub path: PathBuf,
    pub targets: Vec<String>,
    pub device: String,
    pub vendor: String,
    pub pack_id: String,
    pub cpu: String,
    pub groups: Vec<String>,
    pub sources: Vec<String>,
}

pub(crate) fn tag_values(s: &str, tag: &str) -> Vec<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(a) = rest.find(&open) {
        let start = a + open.len();
        let tail = &rest[start..];
        match tail.find(&close) {
            Some(b) => {
                out.push(tail[..b].trim().to_string());
                rest = &tail[b + close.len()..];
            }
            None => break,
        }
    }
    out
}

pub(crate) fn first_tag(s: &str, tag: &str) -> String {
    tag_values(s, tag).into_iter().next().unwrap_or_default()
}

pub fn parse_project(path: &Path, target: &str) -> Result<Project, String> {
    let text = read_lossy(path);
    // Keil 老版本会写出不配对的标签（如 <b498tele498>1</bUseTDR>），先把闭合标签掰正
    let text = fix_malformed_tags(&text);
    let targets = tag_values(&text, "TargetName");
    let sel = if !target.is_empty() {
        target.to_string()
    } else {
        targets.first().cloned().unwrap_or_default()
    };
    // 取选中 Target 的整块
    let block = target_block(&text, &sel).unwrap_or_else(|| text.clone());
    let mut sources = Vec::new();
    for f in tag_values(&block, "FileName") {
        let low = f.to_ascii_lowercase();
        if [".c", ".cpp", ".cxx", ".s", ".asm", ".sx"].iter().any(|x| low.ends_with(x)) {
            sources.push(f);
        }
    }
    Ok(Project {
        path: path.to_path_buf(),
        targets,
        device: first_tag(&block, "Device"),
        vendor: first_tag(&block, "Vendor"),
        pack_id: first_tag(&block, "PackID"),
        cpu: first_tag(&block, "Cpu"),
        groups: tag_values(&block, "GroupName"),
        sources,
    })
}

fn target_block(text: &str, name: &str) -> Option<String> {
    let mut rest = text;
    while let Some(a) = rest.find("<Target>") {
        let tail = &rest[a..];
        let end = tail.find("</Target>")? + "</Target>".len();
        let blk = &tail[..end];
        if first_tag(blk, "TargetName") == name {
            return Some(blk.to_string());
        }
        rest = &tail[end..];
    }
    None
}

pub(crate) fn fix_malformed_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        let t = line.trim();
        if t.starts_with('<') && t.ends_with('>') && !t.starts_with("</") && t.matches('<').count() == 2 {
            if let (Some(o), Some(c)) = (t.find('>'), t.rfind('<')) {
                let open_name = &t[1..o];
                let close_name = &t[c + 1..t.len() - 1];
                if !open_name.starts_with('/') && open_name != close_name && !open_name.contains('/') {
                    let inner = &t[o + 1..c];
                    out.push_str(&format!("<{}>{}</{}>", open_name, inner, open_name));
                    out.push('\n');
                    continue;
                }
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

// ============================================================ 编译日志解析

#[derive(Debug, Clone)]
pub struct Diag {
    pub file: String,
    pub line: i64,
    pub col: i64,
    pub sev: String,
    pub code: String,
    pub msg: String,
}

pub struct LogInfo {
    pub diags: Vec<Diag>,
    pub errors: i64,
    pub warnings: i64,
    pub code_size: i64,
    pub ro: i64,
    pub rw: i64,
    pub zi: i64,
    pub build_time: String,
    pub output: String,
    pub success: bool,
}

pub fn parse_log(text: &str) -> LogInfo {
    let mut diags: Vec<Diag> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if let Some(d) = parse_diag(line) {
            if d.file.len() > 260 {
                continue;
            }
            let dup = diags.iter().any(|x| {
                x.file == d.file && x.line == d.line && x.code == d.code && x.msg == d.msg
            });
            if !dup {
                diags.push(d);
            }
        }
    }
    let errors = find_num(text, "Error(s)").filter(|n| *n >= 0).or_else(|| {
        Some(diags.iter().filter(|d| d.sev == "error").count() as i64)
    }).unwrap_or(0);
    let warnings = find_num(text, "Warning(s)").unwrap_or_else(|| {
        diags.iter().filter(|d| d.sev == "warning").count() as i64
    });
    let (code_size, ro, rw, zi) = size_of(text);
    let build_time = between(text, "Build Time Elapsed:", "\n").unwrap_or_default();
    let output = text
        .find(".axf\"")
        .and_then(|e| {
            let st = text[..e].rfind('"')?;
            Some(text[st + 1..e + 4].to_string())
        })
        .unwrap_or_default();
    let success = errors == 0 && !text.contains("Target not created");
    LogInfo {
        diags,
        errors,
        warnings,
        code_size,
        ro,
        rw,
        zi,
        build_time: build_time.trim().to_string(),
        output,
        success,
    }
}

fn parse_diag(line: &str) -> Option<Diag> {
    // 形如  main.c(25:1): error C2065: msg   /   main.c(25:1): error:  #20: msg
    if let Some(po) = line.find('(') {
        let file = line[..po].to_string();
        let rest = &line[po + 1..];
        if let Some(pc) = rest.find("): ") {
            let nums = &rest[..pc];
            let mut it = nums.split(':');
            let ln: i64 = it.next()?.trim().parse().ok()?;
            let col: i64 = it.next().unwrap_or("0").trim().parse().unwrap_or(0);
            let tail = &rest[pc + 3..];
            let (sev, body) = split_sev(tail)?;
            let (code, msg) = if let Some(r) = body.strip_prefix('#') {
                match r.find(':') {
                    Some(c) => (format!("#{}", r[..c].trim()), r[c + 1..].trim().to_string()),
                    None => (String::new(), body.to_string()),
                }
            } else if let Some(c) = body.find(':') {
                let cdc = body[..c].trim().to_string();
                if cdc
                    .chars()
                    .next()
                    .map(|ch| ch.is_ascii_alphabetic())
                    .unwrap_or(false)
                    && cdc.len() <= 8
                {
                    (cdc, body[c + 1..].trim().to_string())
                } else {
                    (String::new(), body.to_string())
                }
            } else {
                (String::new(), body.to_string())
            };
            return Some(Diag { file, line: ln, col, sev: sev.to_string(), code, msg });
        }
    }
    // 链接错误  .\Objects\app.axf: Error: L6218E: msg
    for sev in ["Error", "Warning"] {
        let pat = format!(": {}: ", sev);
        if let Some(po) = line.find(&pat) {
            let file = line[..po].to_string();
            let body = &line[po + pat.len()..];
            let (code, msg) = match body.find(':') {
                Some(c) => (body[..c].trim().to_string(), body[c + 1..].trim().to_string()),
                None => (String::new(), body.to_string()),
            };
            if !file.is_empty() && !file.contains(' ') {
                return Some(Diag {
                    file,
                    line: 0,
                    col: 0,
                    sev: sev.to_ascii_lowercase(),
                    code,
                    msg,
                });
            }
        }
    }
    None
}

fn split_sev(tail: &str) -> Option<(&'static str, String)> {
    for (pat, name) in [("error:", "error"), ("warning:", "warning"), ("note:", "note")] {
        if let Some(r) = tail.strip_prefix(pat) {
            return Some((name, r.trim_start().to_string()));
        }
    }
    for (pat, name) in [("error ", "error"), ("warning ", "warning"), ("note ", "note")] {
        if let Some(r) = tail.strip_prefix(pat) {
            return Some((name, r.trim_start().to_string()));
        }
    }
    None
}

fn find_num(text: &str, key: &str) -> Option<i64> {
    let pos = text.rfind(key)?;
    // 关键：先掐掉尾部空白，否则 "12 Warning(s)" 里空格会被当成最后一个非数字字符
    let before = text[..pos].trim_end();
    let st = before
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|x| x + 1)
        .unwrap_or(0);
    before[st..].parse().ok()
}

pub(crate) fn size_of(text: &str) -> (i64, i64, i64, i64) {
    let pos = match text.rfind("Program Size:") {
        Some(p) => p,
        None => return (0, 0, 0, 0),
    };
    let line = &text[pos..text[pos..].find('\n').map(|x| pos + x).unwrap_or(text.len())];
    let get = |k: &str| -> i64 {
        line.find(k)
            .and_then(|p| {
                let t = &line[p + k.len()..];
                let t = t.trim_start_matches(['=', ' ']);
                let e = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
                t[..e].parse().ok()
            })
            .unwrap_or(0)
    };
    (get("Code"), get("RO-data"), get("RW-data"), get("ZI-data"))
}

fn between(text: &str, a: &str, b: &str) -> Option<String> {
    let p = text.rfind(a)? + a.len();
    let t = &text[p..];
    let e = t.find(b).unwrap_or(t.len());
    Some(t[..e].trim().to_string())
}

// 错误码知识库（上游 error_parser.py 的中文条目精简移植）
fn knowledge(code: &str) -> (&'static str, &'static [&'static str], &'static [&'static str]) {
    match code.to_ascii_uppercase().as_str() {
        "C2065" => (
            "使用了未声明或未包含头文件的标识符",
            &["变量/函数未声明即使用", "缺少 #include", "拼写错误", "声明被条件编译排除"],
            &["检查拼写与声明位置", "确认头文件路径", "确认宏（如 USE_HAL_DRIVER）已定义"],
        ),
        "C2061" => (
            "语法错误：标识符（常见于缺分号 / 括号不匹配）",
            &["上一行缺 ;", "括号不配对", "结构体/枚举未定义即引用"],
            &["检查上一行分号", "确认类型已定义", "检查括号配对"],
        ),
        "C2064" => (
            "把非函数对象当函数调用",
            &["函数指针用法错误", "漏了调用括号", "宏展开异常"],
            &["确认被调用者是函数或函数指针", "检查宏定义"],
        ),
        "C2099" => (
            "初始化器不是编译期常量",
            &["用运行时值初始化静态/全局变量", "数组长度用非常量"],
            &["改用常量表达式", "或移到运行时赋值"],
        ),
        "C2450" | "L6218E" => (
            "符号未定义：整个工程 + 库里都找不到这个符号的定义",
            &["定义该符号的 .c 没加进工程", "大小写/下划线不一致", "对应 .lib 没链接", "条件编译把定义排除了"],
            &["把定义文件加入对应 Group", "核对声明与定义签名", "检查分散加载与库路径"],
        ),
        "L6220E" => (
            "内存区域属性不足（常见于变量被放进了只读区）",
            &["变量定义在 ROM/const 区", "分散加载文件属性写错"],
            &["检查存储类型", "检查 .sct 文件"],
        ),
        "L6406E" | "L6407E" => (
            "内存溢出：RAM 或 Flash 装不下了",
            &["代码/数据超芯片容量", "ZI 段过大", "分散加载区域配错"],
            &["对比 Program Size 与芯片规格", "开 -Os 或减小缓冲区", "检查 .sct 区域大小"],
        ),
        "L6328W" => (
            "段属性冲突（警告，通常无碍）",
            &["同一符号在不同文件属性不一致"],
            &["统一 extern/static 与 const 声明"],
        ),
        _ => (
            "错误码不在内置知识库",
            &["可能是 armclang/GCC 特有错误", "或语法/链接问题需看上下文"],
            &["贴出 build_log 上下文", "检查出错行附近代码", "查 Keil 编译器手册"],
        ),
    }
}

// ============================================================ 子进程

fn run_uv4(uv4: &Path, args: &[String], cwd: &Path, timeout_s: i64) -> (i32, String, f64) {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let t0 = Instant::now();
    let mut cmd = Command::new(uv4);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(NO_WINDOW);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (-1, format!("启动 UV4 失败：{}", e), 0.0),
    };
    // 等它结束（UV4 是 GUI 程序，用轮询实现超时，避免额外线程）
    let deadline = t0 + std::time::Duration::from_secs(timeout_s.max(10) as u64);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let out = child
                    .wait_with_output()
                    .map(|o| {
                        let mut s = String::from_utf8_lossy(&o.stdout).to_string();
                        s.push_str(&String::from_utf8_lossy(&o.stderr));
                        s
                    })
                    .unwrap_or_default();
                return (st.code().unwrap_or(-1), out.trim().to_string(), t0.elapsed().as_secs_f64());
            }
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    return (-1, format!("超时（>{}s）", timeout_s), t0.elapsed().as_secs_f64());
                }
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
            Err(e) => return (-1, format!("等待 UV4 失败：{}", e), t0.elapsed().as_secs_f64()),
        }
    }
}

// ============================================================ 各工具

pub fn tool_doctor(a: &J) -> Result<String, String> {
    let mut o = vec!["Keil MDK 环境自检".to_string()];
    match uv4_path() {
        Ok(p) => o.push(format!("  UV4.exe   : {}  ✓", p.display())),
        Err(e) => o.push(format!("  UV4.exe   : ✗ {}", e)),
    }
    match find_project(a) {
        Ok(p) => o.push(format!("  默认工程  : {}  ✓", p.display())),
        Err(e) => o.push(format!("  默认工程  : ✗ {}", e)),
    }
    o.push(format!("  MCP 服务  : 内置 Rust 实现（无需 Python / pip）"));
    Ok(o.join("\n"))
}

pub fn tool_discover(a: &J) -> Result<String, String> {
    let dir = {
        let d = s_arg(a, "directory");
        if d.is_empty() {
            std::env::current_dir().map_err(|e| e.to_string())?
        } else {
            PathBuf::from(d)
        }
    };
    if !dir.is_dir() {
        return Ok(format!("目录不存在：{}", dir.display()));
    }
    let mut hits = Vec::new();
    walk(&dir, &mut hits, 0, 6);
    hits.sort();
    if hits.is_empty() {
        return Ok(format!("{} 下没有 .uvprojx", dir.display()));
    }
    let mut o = vec![format!("{} 下找到 {} 个工程：", dir.display(), hits.len())];
    for h in hits.iter().take(50) {
        o.push(format!("  {}", h.display()));
    }
    Ok(o.join("\n"))
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize, max: usize) {
    if depth > max {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out, depth + 1, max);
        } else if p.extension().map(|x| x.eq_ignore_ascii_case("uvprojx")).unwrap_or(false) {
            out.push(p);
        }
    }
}

pub fn tool_project(a: &J) -> Result<String, String> {
    let p = find_project(a)?;
    let info = parse_project(&p, &s_arg(a, "target"))?;
    let mut o = vec![
        format!("工程     : {}", info.path.display()),
        format!("Targets  : {} 个 → {}", info.targets.len(), info.targets.join(", ")),
        format!("芯片     : {}  {}", if info.device.is_empty() { "(未知)" } else { &info.device }, info.vendor),
        format!("Pack     : {}", if info.pack_id.is_empty() { "(无)" } else { &info.pack_id }),
        format!("CPU      : {}", if info.cpu.is_empty() { "(未知)" } else { &info.cpu }),
        format!("分组     : {} 个 → {}", info.groups.len(), info.groups.iter().take(12).cloned().collect::<Vec<_>>().join(", ")),
        format!("源文件   : {} 个", info.sources.len()),
    ];
    for s in info.sources.iter().take(30) {
        o.push(format!("    {}", s));
    }
    if info.sources.len() > 30 {
        o.push(format!("    ...（其余 {} 个省略）", info.sources.len() - 30));
    }
    Ok(o.join("\n"))
}

fn build_impl(a: &J, mode: &str) -> Result<String, String> {
    let proj = find_project(a)?;
    let uv4 = uv4_path()?;
    let log = proj.parent().unwrap_or(Path::new(".")).join(BUILD_LOG);
    let flag = match mode {
        "rebuild" => "-r",
        "clean" => "-c",
        _ => "-b",
    };
    let mut args = vec![
        flag.to_string(),
        proj.display().to_string(),
        "-j0".to_string(),
        "-o".to_string(),
        log.display().to_string(),
    ];
    let tgt = s_arg(a, "target");
    if !tgt.is_empty() {
        args.push("-t".to_string());
        args.push(tgt);
    }
    let (code, extra, dt) = run_uv4(&uv4, &args, proj.parent().unwrap_or(Path::new(".")), i_arg(a, "timeout", 600));
    let text = if log.exists() { read_lossy(&log) } else { String::new() };
    let info = parse_log(&text);
    let head = match mode {
        "rebuild" => "全量重编",
        "clean" => "清理",
        _ => "编译",
    };
    let mut o = vec![format!(
        "{}{}（UV4 退出码 {}，耗时 {:.1}s）",
        head,
        if info.success { "成功" } else { "失败" },
        code,
        dt
    )];
    if info.errors > 0 || info.warnings > 0 {
        o.push(format!("错误 {} / 警告 {}", info.errors, info.warnings));
    }
    if info.code_size > 0 || info.zi > 0 {
        o.push(format!(
            "尺寸：Code={} RO={} RW={} ZI={} 字节",
            info.code_size, info.ro, info.rw, info.zi
        ));
    }
    if !info.output.is_empty() {
        o.push(format!("产物：{}", info.output));
    }
    if !info.build_time.is_empty() {
        o.push(format!("编译器计时：{}", info.build_time));
    }
    let errs: Vec<&Diag> = info.diags.iter().filter(|d| d.sev == "error").take(15).collect();
    if !errs.is_empty() {
        o.push("--- 错误（前 15 条）---".to_string());
        for d in errs {
            let loc = if d.line > 0 {
                format!("{}({}:{})", d.file, d.line, d.col)
            } else {
                d.file.clone()
            };
            o.push(format!("  {}: {} {}", loc, d.code, d.msg));
        }
    }
    let warns: Vec<&Diag> = info.diags.iter().filter(|d| d.sev == "warning").take(5).collect();
    if !warns.is_empty() {
        o.push("--- 警告（前 5 条）---".to_string());
        for d in warns {
            let loc = if d.line > 0 { format!("{}({})", d.file, d.line) } else { d.file.clone() };
            o.push(format!("  {}: {}", loc, d.msg));
        }
    }
    if !extra.is_empty() {
        o.push(format!("[UV4] {}", extra.chars().take(500).collect::<String>()));
    }
    Ok(o.join("\n"))
}

pub fn tool_build(a: &J) -> Result<String, String> {
    build_impl(a, "build")
}
pub fn tool_rebuild(a: &J) -> Result<String, String> {
    build_impl(a, "rebuild")
}
pub fn tool_clean(a: &J) -> Result<String, String> {
    build_impl(a, "clean")
}

pub fn tool_errors(a: &J) -> Result<String, String> {
    let text = if let Some(v) = a.get("log_content") {
        v.as_str().to_string()
    } else {
        let proj = find_project(a)?;
        let lp = s_arg(a, "log_path");
        let log = if lp.is_empty() {
            proj.parent().unwrap_or(Path::new(".")).join(BUILD_LOG)
        } else {
            PathBuf::from(lp)
        };
        if !log.exists() {
            return Ok(format!("没有日志：{}，先跑一次 keil_build", log.display()));
        }
        read_lossy(&log)
    };
    let info = parse_log(&text);
    let mut o = vec![format!(
        "错误 {} / 警告 {} / 产物 {}",
        info.errors,
        info.warnings,
        if info.output.is_empty() { "(无)" } else { &info.output }
    )];
    for d in info.diags.iter().take(50) {
        let loc = if d.line > 0 {
            format!("{}({}:{})", d.file, d.line, d.col)
        } else {
            d.file.clone()
        };
        o.push(format!("  [{}] {} {} {}", d.sev, loc, d.code, d.msg));
    }
    Ok(o.join("\n"))
}

pub fn tool_explain(a: &J) -> Result<String, String> {
    let mut code = s_arg(a, "code").trim().to_string();
    let msg = s_arg(a, "message");
    if code.is_empty() && !msg.is_empty() {
        // 从原文里抠一个形如 C2065 / L6218E 的码
        let bytes: Vec<char> = msg.chars().collect();
        let mut i = 0;
        while i < bytes.len() {
            if "CLE".contains(bytes[i]) && i + 5 <= bytes.len() {
                let cand: String = bytes[i..i + 5].iter().collect();
                if cand[1..].chars().all(|c| c.is_ascii_digit()) {
                    code = cand;
                    break;
                }
            }
            i += 1;
        }
    }
    let (exp, causes, fixes) = knowledge(&code);
    let mut o = vec![
        format!("错误码 : {}", if code.is_empty() { "(未识别)" } else { &code }),
        format!("含义   : {}", exp),
    ];
    if !msg.is_empty() {
        o.push(format!("原文   : {}", msg));
    }
    o.push("常见原因：".to_string());
    for c in causes {
        o.push(format!("  - {}", c));
    }
    o.push("修复建议：".to_string());
    for f in fixes {
        o.push(format!("  - {}", f));
    }
    Ok(o.join("\n"))
}

fn check_file(a: &J) -> Result<PathBuf, String> {
    let f = s_arg(a, "file");
    if f.is_empty() {
        return Err("缺少 file 参数".into());
    }
    let p = PathBuf::from(&f);
    if !p.is_file() {
        return Err(format!("文件不存在：{}", f));
    }
    Ok(p)
}

pub fn tool_sread(a: &J) -> Result<String, String> {
    let p = check_file(a)?;
    let text = read_lossy(&p);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len() as i64;
    let start = i_arg(a, "start_line", 1).max(1);
    let end = i_arg(a, "end_line", total).min(total);
    let mut o = vec![format!("{}（共 {} 行，显示 {}..{}）", p.display(), total, start, end)];
    for i in start..=end {
        if i >= 1 && (i as usize) <= lines.len() {
            o.push(format!("{:>5}| {}", i, lines[(i - 1) as usize]));
        }
    }
    Ok(o.join("\n"))
}

pub fn tool_sedit(a: &J) -> Result<String, String> {
    let p = check_file(a)?;
    let text = read_lossy(&p);
    let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let total = lines.len() as i64;
    let s = i_arg(a, "start_line", 0);
    let e = i_arg(a, "end_line", 0);
    if s < 1 || e < s || e > total {
        return Err(format!("行号范围 {}..{} 非法（文件共 {} 行）", s, e, total));
    }
    let newc = s_arg(a, "new_content");
    let repl: Vec<String> = newc.lines().map(|x| x.to_string()).collect();
    let n = repl.len();
    lines.splice((s - 1) as usize..e as usize, repl);
    // 备份
    let bdir = p.parent().unwrap_or(Path::new(".")).join(".keil-mcp-backups");
    let _ = std::fs::create_dir_all(&bdir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stem = p.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let bak = bdir.join(format!("{}.{}.bak", stem, stamp));
    let _ = std::fs::write(&bak, &text);
    std::fs::write(&p, lines.join("\n")).map_err(|e| format!("写入失败：{}", e))?;
    Ok(format!(
        "已改 {}\n替换 {} 行\n备份 {}",
        p.display(),
        n,
        bak.display()
    ))
}

pub fn tool_ssearch(a: &J) -> Result<String, String> {
    let root = {
        let d = s_arg(a, "path");
        if d.is_empty() {
            std::env::current_dir().map_err(|e| e.to_string())?
        } else {
            PathBuf::from(d)
        }
    };
    let pat = s_arg(a, "pattern").to_ascii_lowercase();
    if pat.is_empty() {
        return Err("缺少 pattern".into());
    }
    let limit = i_arg(a, "max", 100) as usize;
    let mut hits = Vec::new();
    search_dir(&root, &pat, &mut hits, limit, 0);
    if hits.is_empty() {
        return Ok("没有匹配".into());
    }
    Ok(format!("命中 {} 处\n{}", hits.len(), hits.join("\n")))
}

fn search_dir(dir: &Path, pat: &str, hits: &mut Vec<String>, limit: usize, depth: usize) {
    if depth > 8 || hits.len() >= limit {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        if hits.len() >= limit {
            return;
        }
        let p = e.path();
        let name = p.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
        if name.starts_with('.') || name == "Objects" || name == "Listings" {
            continue;
        }
        if p.is_dir() {
            search_dir(&p, pat, hits, limit, depth + 1);
            continue;
        }
        let ext = p.extension().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "c" | "h" | "cpp" | "hpp" | "s" | "asm" | "sct" | "ld") {
            continue;
        }
        let text = read_lossy(&p);
        for (i, line) in text.lines().enumerate() {
            if line.to_ascii_lowercase().contains(pat) {
                hits.push(format!("{}({}): {}", p.display(), i + 1, line.trim().chars().take(200).collect::<String>()));
                if hits.len() >= limit {
                    return;
                }
            }
        }
    }
}

pub fn tool_flash(a: &J) -> Result<String, String> {
    if !b_arg(a, "confirm") {
        return Ok("烧录属于破坏性操作，请传 confirm: true 再执行".into());
    }
    let proj = find_project(a)?;
    let uv4 = uv4_path()?;
    let log = proj.parent().unwrap_or(Path::new(".")).join(FLASH_LOG);
    let mut args = vec![
        "-f".to_string(),
        proj.display().to_string(),
        "-j0".to_string(),
        "-o".to_string(),
        log.display().to_string(),
    ];
    let tgt = s_arg(a, "target");
    if !tgt.is_empty() {
        args.push("-t".to_string());
        args.push(tgt);
    }
    let (code, extra, dt) = run_uv4(&uv4, &args, proj.parent().unwrap_or(Path::new(".")), 180);
    let text = if log.exists() { read_lossy(&log) } else { String::new() };
    let ok = ["Verify OK", "Programming Done", "Application running", "Erase Done"]
        .iter()
        .any(|k| text.contains(k));
    let tail: Vec<&str> = text.lines().rev().take(25).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    Ok(format!(
        "{}（退出码 {}，{:.1}s）\n{}\n--- 日志尾部 ---\n{}",
        if ok { "烧录成功" } else { "烧录结束" },
        code,
        dt,
        extra.chars().take(300).collect::<String>(),
        tail.join("\n")
    ))
}

pub fn tool_open(a: &J) -> Result<String, String> {
    let proj = find_project(a)?;
    let uv4 = uv4_path()?;
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new(&uv4);
    cmd.arg(&proj).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(NO_WINDOW);
    cmd.spawn().map_err(|e| format!("启动失败：{}", e))?;
    Ok(format!("已在 GUI 打开：{}", proj.display()))
}

pub fn tool_last_log(a: &J) -> Result<String, String> {
    let proj = find_project(a)?;
    let which = {
        let w = s_arg(a, "which");
        if w.is_empty() { BUILD_LOG.to_string() } else { w }
    };
    let log = proj.parent().unwrap_or(Path::new(".")).join(which);
    if !log.exists() {
        return Ok(format!("没有日志：{}", log.display()));
    }
    let text = read_lossy(&log);
    let n = i_arg(a, "lines", 120) as usize;
    let all: Vec<&str> = text.lines().collect();
    let st = all.len().saturating_sub(n);
    Ok(all[st..].join("\n"))
}

pub fn tool_debug(a: &J) -> Result<String, String> {
    let proj = find_project(a)?;
    let uv4 = uv4_path()?;
    let bp = {
        let b = s_arg(a, "breakpoint");
        if b.is_empty() { "main".to_string() } else { b }
    };
    let script = {
        let s = s_arg(a, "ini_script");
        if s.is_empty() {
            format!(
                "FUNC void Setup(void) {{\n  Break.Set {}\n  Go\n  printf(\"DEBUG-SESSION-COMPLETE\\n\")\n}}\nSetup()\n",
                bp
            )
        } else {
            s
        }
    };
    let dir = proj.parent().unwrap_or(Path::new(".")).join(".keil-mcp-ini");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let ini = dir.join(format!("dbg_{}.ini", stamp));
    std::fs::write(&ini, &script).map_err(|e| e.to_string())?;
    let mut args = vec!["-d".to_string(), proj.display().to_string(), "-j0".to_string()];
    let tgt = s_arg(a, "target");
    if !tgt.is_empty() {
        args.push("-t".to_string());
        args.push(tgt);
    }
    let (code, extra, dt) = run_uv4(&uv4, &args, proj.parent().unwrap_or(Path::new(".")), i_arg(a, "timeout", 180));
    Ok(format!(
        "调试会话结束（退出码 {}，{:.1}s）\nini: {}\n{}",
        code,
        dt,
        ini.display(),
        extra.chars().take(2000).collect::<String>()
    ))
}

// ============================================================ 工具注册表

type Handler = fn(&J) -> Result<String, String>;

pub struct ToolDef {
    pub name: &'static str,
    pub desc: &'static str,
    pub props: &'static [(&'static str, &'static str)],
    pub f: Handler,
}

pub const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "keil_doctor",
        desc: "检查 Keil 环境：UV4.exe 是否可定位、默认工程、MCP 服务状态",
        props: &[],
        f: tool_doctor,
    },
    ToolDef {
        name: "keil_discover",
        desc: "在目录里递归搜索 .uvprojx 工程",
        props: &[("directory", "目录，默认当前目录")],
        f: tool_discover,
    },
    ToolDef {
        name: "keil_project",
        desc: "解析工程：Targets、芯片、Pack、CPU、分组、源文件清单",
        props: &[("project", ".uvprojx 路径（可省）"), ("target", "Target 名（可省）")],
        f: tool_project,
    },
    ToolDef {
        name: "keil_build",
        desc: "增量编译，返回错误数/警告数/Code-RO-RW-ZI 尺寸/产物/前 15 条结构化错误",
        props: &[
            ("project", ".uvprojx 路径"),
            ("target", "Target 名"),
            ("timeout", "超时秒数，默认 600"),
        ],
        f: tool_build,
    },
    ToolDef {
        name: "keil_rebuild",
        desc: "全量重新编译（UV4 -r）",
        props: &[("project", ".uvprojx"), ("target", "Target")],
        f: tool_rebuild,
    },
    ToolDef {
        name: "keil_clean",
        desc: "清理中间文件（UV4 -c）",
        props: &[("project", ".uvprojx"), ("target", "Target")],
        f: tool_clean,
    },
    ToolDef {
        name: "keil_errors",
        desc: "把编译日志解析成结构化错误（文件/行/列/错误码/信息）",
        props: &[
            ("project", ".uvprojx"),
            ("log_path", "指定日志文件"),
            ("log_content", "直接给日志文本"),
        ],
        f: tool_errors,
    },
    ToolDef {
        name: "keil_explain",
        desc: "解释编译器错误码，给出常见原因与修复建议",
        props: &[("code", "如 C2065 / L6218E"), ("message", "错误原文（可省）")],
        f: tool_explain,
    },
    ToolDef {
        name: "keil_sread",
        desc: "带行号读取源码",
        props: &[
            ("file", "源文件路径"),
            ("start_line", "起始行"),
            ("end_line", "结束行"),
        ],
        f: tool_sread,
    },
    ToolDef {
        name: "keil_sedit",
        desc: "按行区间替换源码，改前自动备份到 .keil-mcp-backups/",
        props: &[
            ("file", "源文件"),
            ("start_line", "起始行"),
            ("end_line", "结束行"),
            ("new_content", "新内容"),
        ],
        f: tool_sedit,
    },
    ToolDef {
        name: "keil_ssearch",
        desc: "在源码里按关键字搜索（不区分大小写）",
        props: &[("pattern", "关键字"), ("path", "根目录"), ("max", "最多条数")],
        f: tool_ssearch,
    },
    ToolDef {
        name: "keil_flash",
        desc: "把固件烧进芯片（UV4 -f，走工程里配的调试器）；必须 confirm:true",
        props: &[("project", ".uvprojx"), ("target", "Target"), ("confirm", "必须为 true")],
        f: tool_flash,
    },
    ToolDef {
        name: "keil_open",
        desc: "在 µVision 图形界面里打开工程",
        props: &[("project", ".uvprojx")],
        f: tool_open,
    },
    ToolDef {
        name: "keil_last_log",
        desc: "读最近一次编译/烧录日志尾部",
        props: &[
            ("project", ".uvprojx"),
            ("which", "keil_build.log 或 keil_flash.log"),
            ("lines", "行数，默认 120"),
        ],
        f: tool_last_log,
    },
    ToolDef {
        name: "keil_debug",
        desc: "用 UV4 -d + ini 脚本跑一次无头调试（断点/运行/打印）",
        props: &[
            ("project", ".uvprojx"),
            ("target", "Target"),
            ("breakpoint", "断点位置，默认 main"),
            ("ini_script", "自定义 ini 脚本"),
            ("timeout", "超时秒数"),
        ],
        f: tool_debug,
    },
    ToolDef {
        name: "keil_inventory",
        desc: "工程结构分类：按分组/文件类型/目录统计文件数与体积，列出最大文件（大型工程分片梳理用）",
        props: &[("project", ".uvprojx"), ("target", "Target")],
        f: crate::flow::tool_inventory,
    },
    ToolDef {
        name: "keil_memory",
        desc: "Flash/RAM 分区与余量：读工程 IRAM/IROM 地址范围算容量，对比最近一次编译的占用，给百分比和剩余",
        props: &[("project", ".uvprojx"), ("target", "Target")],
        f: crate::flow::tool_memory,
    },
    ToolDef {
        name: "keil_modules",
        desc: "模块依赖分析：扫工程 C/H 的 #include，给被依赖排行、相互依赖（循环）、没被引用的头文件",
        props: &[
            ("project", ".uvprojx"),
            ("target", "Target"),
            ("max_files", "最多扫描文件数，默认 400"),
        ],
        f: crate::flow::tool_modules,
    },
    ToolDef {
        name: "keil_map",
        desc: "解析链接 map：各 .o 模块的 Code/RO/RW/ZI 占用排行，定位最占 Flash/RAM 的模块",
        props: &[("project", ".uvprojx"), ("target", "Target")],
        f: crate::flow::tool_map,
    },
    ToolDef {
        name: "keil_audit",
        desc: "编译审查：按警告类型与文件聚合统计，给出收敛建议（配合 keil_build 使用）",
        props: &[
            ("project", ".uvprojx"),
            ("log_path", "指定日志文件"),
            ("log_content", "直接给日志文本"),
        ],
        f: crate::flow::tool_audit,
    },
];

fn tool_schema(t: &ToolDef) -> J {
    let mut props = Vec::new();
    for (k, d) in t.props {
        props.push((
            k.to_string(),
            J::Obj(vec![
                ("type".into(), J::Str("string".into())),
                ("description".into(), J::Str(d.to_string())),
            ]),
        ));
    }
    J::Obj(vec![
        ("type".into(), J::Str("object".into())),
        ("properties".into(), J::Obj(props)),
    ])
}

// ============================================================ MCP 循环

thread_local! {
    /// HTTP 传输时把响应捕获到内存，而不是写到 stdout。
    static CAP: std::cell::RefCell<Option<Vec<u8>>> = std::cell::RefCell::new(None);
}

struct CapWriter;

impl Write for CapWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let captured = CAP.with(|c| {
            let mut b = c.borrow_mut();
            match b.as_mut() {
                Some(v) => {
                    v.extend_from_slice(buf);
                    true
                }
                None => false,
            }
        });
        if !captured {
            let mut o = std::io::stdout();
            o.write_all(buf)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 处理一条 JSON-RPC 请求并返回响应正文；无响应（通知）时返回 None。
/// stdio 与 HTTP 两种传输共用同一套协议实现。
pub fn handle_str(line: &str) -> Option<String> {
    let prev = CAP.with(|c| c.replace(Some(Vec::new())));
    handle(line);
    let buf = CAP.with(|c| c.replace(prev)).unwrap_or_default();
    if buf.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&buf).trim_end().to_string())
    }
}

fn emit(out: &mut impl Write, v: J) {
    let s = v.to_json();
    let _ = writeln!(out, "{}", s);
    let _ = out.flush();
}

fn reply_ok(mid: &J, text: String) {
    let mut out = CapWriter;
    emit(
        &mut out,
        J::Obj(vec![
            ("jsonrpc".into(), J::Str("2.0".into())),
            ("id".into(), mid.clone()),
            (
                "result".into(),
                J::Obj(vec![
                    (
                        "content".into(),
                        J::Arr(vec![J::Obj(vec![
                            ("type".into(), J::Str("text".into())),
                            ("text".into(), J::Str(text)),
                        ])]),
                    ),
                    ("isError".into(), J::Bool(false)),
                ]),
            ),
        ]),
    );
}

fn reply_err(mid: &J, text: String) {
    let mut out = CapWriter;
    emit(
        &mut out,
        J::Obj(vec![
            ("jsonrpc".into(), J::Str("2.0".into())),
            ("id".into(), mid.clone()),
            (
                "result".into(),
                J::Obj(vec![
                    (
                        "content".into(),
                        J::Arr(vec![J::Obj(vec![
                            ("type".into(), J::Str("text".into())),
                            ("text".into(), J::Str(text)),
                        ])]),
                    ),
                    ("isError".into(), J::Bool(true)),
                ]),
            ),
        ]),
    );
}

fn reply_raw(mid: &J, result: J) {
    let mut out = CapWriter;
    emit(
        &mut out,
        J::Obj(vec![
            ("jsonrpc".into(), J::Str("2.0".into())),
            ("id".into(), mid.clone()),
            ("result".into(), result),
        ]),
    );
}

fn handle(line: &str) {
    let msg = match parse_json(line) {
        Some(m) => m,
        None => return,
    };
    let method = msg.get("method").map(|v| v.as_str().to_string()).unwrap_or_default();
    let mid = msg.get("id").cloned().unwrap_or(J::Null);

    match method.as_str() {
        "initialize" => reply_raw(
            &mid,
            J::Obj(vec![
                ("protocolVersion".into(), J::Str("2024-11-05".into())),
                (
                    "capabilities".into(),
                    J::Obj(vec![("tools".into(), J::Obj(vec![]))]),
                ),
                (
                    "serverInfo".into(),
                    J::Obj(vec![
                        ("name".into(), J::Str("keil-mcp".into())),
                        ("version".into(), J::Str("2.0.0-rust".into())),
                    ]),
                ),
            ]),
        ),
        "notifications/initialized" => {}
        "ping" => reply_raw(&mid, J::Obj(vec![])),
        "tools/list" => {
            let list: Vec<J> = TOOLS
                .iter()
                .map(|t| {
                    J::Obj(vec![
                        ("name".into(), J::Str(t.name.into())),
                        ("description".into(), J::Str(t.desc.into())),
                        ("inputSchema".into(), tool_schema(t)),
                    ])
                })
                .collect();
            reply_raw(&mid, J::Obj(vec![("tools".into(), J::Arr(list))]));
        }
        "tools/call" => {
            let params = msg.get("params").cloned().unwrap_or(J::Null);
            let name = params.get("name").map(|v| v.as_str().to_string()).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or(J::Obj(vec![]));
            match TOOLS.iter().find(|t| t.name == name) {
                Some(t) => match (t.f)(&args) {
                    Ok(s) => reply_ok(&mid, s),
                    Err(e) => reply_err(&mid, format!("执行失败：{}", e)),
                },
                None => reply_err(&mid, format!("未知工具：{}", name)),
            }
        }
        _ => {
            if !matches!(mid, J::Null) {
                let mut out = CapWriter;
                emit(
                    &mut out,
                    J::Obj(vec![
                        ("jsonrpc".into(), J::Str("2.0".into())),
                        ("id".into(), mid),
                        (
                            "error".into(),
                            J::Obj(vec![
                                ("code".into(), J::Num(-32601.0)),
                                ("message".into(), J::Str(format!("Method not found: {}", method))),
                            ]),
                        ),
                    ]),
                );
            }
        }
    }
}

/// 进入 MCP 服务循环。返回进程退出码。
/// 默认 stdio（AI 客户端用管道拉起）；`--http [--port N]` 走本地 HTTP。
pub fn run() -> i32 {
    let argv: Vec<String> = std::env::args().collect();
    let mut http = false;
    let mut port: u16 = 0;
    let mut i = 2;
    while i < argv.len() {
        match argv[i].as_str() {
            "--http" => http = true,
            "--port" => {
                i += 1;
                if let Some(v) = argv.get(i) {
                    if let Ok(p) = v.parse::<u16>() {
                        port = p;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    if http {
        let cfg = crate::config::Config::load();
        let p = if port != 0 { port } else { cfg.mcp_port };
        let host = cfg.mcp_host.clone();
        return crate::httpsrv::serve(&host, p);
    }

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        handle(l);
    }
    0
}

// ============================================================ GUI 用的小工具

/// 生成可直接粘进 MCP 客户端配置的 JSON 片段。
/// 找得到工程就把 KEIL_PROJECT 写进去；找不到就省略这一段，避免让用户去改一个假路径。
pub fn client_config(exe: &Path) -> String {
    let exe_s = exe.display().to_string().replace('\\', "\\\\");
    match find_project(&J::Obj(vec![])) {
        Ok(p) => {
            let proj = p.display().to_string().replace('\\', "\\\\");
            format!(
                "{{\n  \"mcpServers\": {{\n    \"keil\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"],\n      \"env\": {{ \"KEIL_PROJECT\": \"{}\" }}\n    }}\n  }}\n}}",
                exe_s, proj
            )
        }
        Err(_) => format!(
            "{{\n  \"mcpServers\": {{\n    \"keil\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}",
            exe_s
        ),
    }
}

/// 自检：直接调 doctor，给 GUI 一个可显示的结果
pub fn self_check(exe: &Path) -> String {
    let mut o = Vec::new();
    match uv4_path() {
        Ok(p) => o.push(format!("UV4: {}", p.display())),
        Err(_) => o.push("UV4: 未找到".to_string()),
    }
    o.push(format!("工具数: {}", TOOLS.len()));
    o.push(format!("服务程序: {}", exe.display()));
    o.join(" · ")
}