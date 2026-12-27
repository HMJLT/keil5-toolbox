//! MCP（Model Context Protocol）stdio 服务：把 Keil MDK 的编译 / 烧录 / 调试能力
//! 暴露成 AI 可直接调用的工具，实现「改代码 → 编译 → 读错误 → 再改 → 烧录」闭环。
//!
//! 二次开发自 https://github.com/ZMC1011/dsh-keil-mcp (MIT, Copyright (c) 2026 ZMC1011)
//! 改动：纯 Rust 零依赖重写、去掉 pyOCD 依赖、补 armclang `#20` 诊断格式、工具名统一 keil_*。
//!
//! 用法：`Keil5Toolbox.exe mcp`，由 MCP 客户端以管道方式拉起（stdin/stdout 传 JSON-RPC）。

use std::fs;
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

mod json;
mod rpc;
pub use json::parse_json;
pub(crate) use rpc::{handle_str, PROTOCOLS};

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
    if explicit.trim().is_empty() {
        return Err("缺少 project 参数：工程路径只能由调用方在请求里显式给出，本工具不读取环境变量、也不自动搜索".into());
    }
    let p = PathBuf::from(explicit.trim());
    if p.is_file() {
        return Ok(p);
    }
    Err(format!("工程不存在：{}", p.display()))
}

/// 与字典和编辑器使用相同的 BOM、UTF-8、UTF-16 及 GBK 解码规则。
pub(crate) fn read_lossy(p: &Path) -> String {
    crate::enc::read_text(p).unwrap_or_default()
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
    let success = !text.trim().is_empty()
        && errors == 0
        && !diags.iter().any(|d| d.sev == "error")
        && !text.contains("Target not created");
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
        "C4013" => (
            "隐式声明函数：调用前没有可见原型",
            &["缺少 #include", "原型写在 .c 里而不是头文件", "C89 允许隐式声明，C99 起报错"],
            &["补上头文件并包含", "把原型移到 .h", "检查函数名拼写"],
        ),
        "C4030" => (
            "函数实参个数与原型不一致",
            &["改过原型但没同步调用点", "宏展开后参数数量变化"],
            &["核对原型与调用", "检查宏参数"],
        ),
        "C4047" => (
            "间接寻址级别不同：指针层级或类型不匹配",
            &["把变量当地址传入", "指针类型缺少转换", "数组与指针混用"],
            &["核对形参类型", "必要时显式转换", "检查 & 与 * 的使用"],
        ),
        "C4067" => (
            "预处理指令后出现多余字符",
            &["#endif 后面跟了注释以外的内容", "宏定义行尾多余符号"],
            &["清理该行", "把说明改成注释"],
        ),
        "C90" | "C99" => (
            "语言模式/扩展相关的编译诊断",
            &["工程用了 C99 写法但编译器按 C90 处理", "使用了 GNU 扩展"],
            &["在 Target 选项里打开 C99/C11", "或改写为兼容写法"],
        ),
        "L6915E" => (
            "库函数被重复定义",
            &["同时链接了 microlib 与标准库", "自写了同名函数"],
            &["只保留一种 C 库", "改名自定义实现"],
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
        Ok(p) => o.push(format!("  本次工程  : {}  ✓", p.display())),
        Err(_) => o.push("  本次工程  : 未提供（每个请求都要在 project 参数里给出）".into()),
    }
    o.push(format!("  工具数量  : {}（含源码写入与请求日志）", TOOLS.len()));
    o.push("  MCP 服务  : 内置 Rust 实现（无需 Python / pip）".into());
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

fn build_confirmed(mode: &str, code: i32, text: &str, info: &LogInfo) -> bool {
    if !info.success || !(code == 0 || (code == 1 && info.warnings > 0)) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if ["failed", "aborted", "cancelled", "canceled", "fatal error", "target not created"]
        .iter().any(|marker| lower.contains(marker)) {
        return false;
    }
    // A clean operation or a no-op incremental build may omit the error summary.
    mode == "clean" || find_num(text, "Error(s)") == Some(0)
        || lower.contains("up to date") || lower.contains("up-to-date")
}

#[test]
fn build_needs_current_evidence_and_a_matching_exit_code() {
    let good = r#""Objects\demo.axf" - 0 Error(s), 0 Warning(s)."#;
    for (mode, code, text, success) in [
        ("build", 0, good, true),
        ("build", -1, good, false),
        ("build", 2, good, false),
        ("build", 0, "", false),
        ("build", 0, "compiling...", false),
        ("rebuild", 1, "0 Error(s), 2 Warning(s).", true),
        ("rebuild", 0, "1 Error(s), 0 Warning(s).", false),
        ("build", 0, "Target is up-to-date.", true),
        ("clean", 0, "Clean target 'Demo'", true),
        ("clean", 0, "Operation aborted", false),
    ] {
        assert_eq!(build_confirmed(mode, code, text, &parse_log(text)), success, "{text}");
    }
}

fn build_impl(a: &J, mode: &str) -> Result<String, String> {
    let proj = std::env::current_dir().map_err(|e| e.to_string())?.join(find_project(a)?);
    let uv4 = uv4_path()?;
    let dir = proj.parent().ok_or("找不到工程目录")?;
    // A failed launch must never reuse an earlier successful build's log.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?.as_nanos();
    let log = dir.join(format!("keil_build.{}.{stamp}.log", std::process::id()));
    std::fs::File::create_new(&log).map_err(|e| format!("无法新建编译日志：{e}"))?;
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
    let (code, extra, dt) = run_uv4(&uv4, &args, dir, i_arg(a, "timeout", 600));
    let text = crate::enc::read_text(&log).map_err(|e| format!("无法读取本次编译日志（退出码 {code}）：{e}"))?;
    let info = parse_log(&text);
    let confirmed = build_confirmed(mode, code, &text, &info);
    let head = match mode {
        "rebuild" => "全量重编",
        "clean" => "清理",
        _ => "编译",
    };
    let mut o = vec![format!(
        "{}{}（UV4 退出码 {}，耗时 {:.1}s）",
        head,
        if confirmed { "成功" } else { "失败或未能确认完成" },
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
    let errs: Vec<&Diag> = info.diags.iter().filter(|d| d.sev == "error").collect();
    if !errs.is_empty() {
        o.push(format!("--- 错误 {} 条（完整）---", errs.len()));
        for d in errs {
            let loc = if d.line > 0 {
                format!("{}({}:{})", d.file, d.line, d.col)
            } else {
                d.file.clone()
            };
            o.push(format!("  {}: {} {}", loc, d.code, d.msg));
        }
    }
    let warns: Vec<&Diag> = info.diags.iter().filter(|d| d.sev == "warning").collect();
    if !warns.is_empty() {
        o.push(format!("--- 警告 {} 条（完整）---", warns.len()));
        for d in warns.iter().take(300) {
            let loc = if d.line > 0 { format!("{}({})", d.file, d.line) } else { d.file.clone() };
            o.push(format!("  {}: {}", loc, d.msg));
        }
        if warns.len() > 300 {
            o.push(format!("  ...其余 {} 条警告可用 keil_errors 查看", warns.len() - 300));
        }
    }
    if !extra.is_empty() {
        o.push(format!("[UV4] {}", extra.chars().take(500).collect::<String>()));
    }
    if let Err(e) = std::fs::rename(&log, dir.join(BUILD_LOG)) {
        o.push(format!("未更新最近日志：{e}。本次日志保留在 {}", log.display()));
    }
    if confirmed { Ok(o.join("\n")) } else { Err(o.join("\n")) }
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
    let mut order: Vec<usize> = (0..info.diags.len()).collect();
    order.sort_by_key(|i| {
        let d = &info.diags[*i];
        (
            usize::from(d.sev.to_ascii_lowercase().starts_with('w')),
            d.file.to_ascii_lowercase(),
            d.line,
        )
    });
    let mut o = vec![format!(
        "错误 {} / 警告 {} / 产物 {}",
        info.errors,
        info.warnings,
        if info.output.is_empty() { "(无)" } else { &info.output }
    )];
    o.push(String::new());
    o.push(format!("【逐条】错误优先，共 {} 条", order.len()));
    for i in order.iter() {
        let d = &info.diags[*i];
        let loc = if d.line > 0 {
            format!("{}({}:{})", d.file, d.line, d.col)
        } else {
            d.file.clone()
        };
        o.push(format!("  [{}] {} {} {}", d.sev, loc, d.code, d.msg));
    }
    if info.errors > 0 {
        let mut by_file: Vec<(String, usize)> = Vec::new();
        let mut by_code: Vec<(String, usize)> = Vec::new();
        for d in &info.diags {
            if d.sev.to_ascii_lowercase().starts_with('w') {
                continue;
            }
            for (list, key) in [(&mut by_file, d.file.trim().to_string()), (&mut by_code, d.code.trim().to_string())] {
                if key.is_empty() {
                    continue;
                }
                match list.iter_mut().find(|r| r.0 == key) {
                    Some(r) => r.1 += 1,
                    None => list.push((key, 1)),
                }
            }
        }
        by_file.sort_by(|x, y| y.1.cmp(&x.1));
        by_code.sort_by(|x, y| y.1.cmp(&x.1));
        o.push(String::new());
        o.push("【错误集中处】Top 5".to_string());
        for (f, c) in by_file.iter().take(5) {
            o.push(format!("  ×{:<3} {}", c, f));
        }
        if !by_code.is_empty() {
            let list: Vec<String> = by_code
                .iter()
                .take(5)
                .map(|(c, n)| format!("{} ×{}", if c.is_empty() { "(无码)" } else { c }, n))
                .collect();
            o.push(format!("【错误码】{}", list.join("  ")));
        }
        o.push("【下一步】keil_explain 查错误码含义，keil_sread 看对应行；本工具不改源码".to_string());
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
    let mut p = PathBuf::from(&f);
    if p.is_relative() {
        let proj = s_arg(a, "project");
        if !proj.is_empty() {
            if let Some(dir) = PathBuf::from(&proj).parent() {
                p = dir.join(&p);
            }
        }
    }
    if !p.is_file() {
        return Err(format!("文件不存在：{}", p.display()));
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

mod flash;
pub use flash::tool_flash;
mod source_write;
pub use source_write::{tool_edit, tool_scaffold, tool_write};
mod audit;
mod workflow;
pub use audit::tool_requests;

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
    if !s_arg(a, "breakpoint").is_empty() || !s_arg(a, "ini_script").is_empty() {
        return Err("µVision -d 使用目标的 Debug Initialization File。请先配置该文件，再调用本工具".into());
    }
    let log = PathBuf::from(s_arg(a, "debug_log"));
    let read_log = !log.as_os_str().is_empty();
    if read_log {
        if !log.is_absolute() || fs::symlink_metadata(&log).is_ok() {
            return Err("debug_log 必须是尚不存在的绝对路径".into());
        }
        if !log.parent().is_some_and(Path::is_dir) {
            return Err("debug_log 的父目录必须存在".into());
        }
    }
    let mut args = vec!["-d".to_string(), proj.display().to_string(), "-j0".to_string()];
    let target = s_arg(a, "target");
    if !target.is_empty() {
        args.push("-t".to_string());
        args.push(target);
    }
    let (code, extra, elapsed) = run_uv4(
        &uv4, &args, proj.parent().unwrap_or(Path::new(".")), i_arg(a, "timeout", 180),
    );
    if code != 0 {
        return Err(format!("µVision 调试退出码 {code}（{elapsed:.1}s）\n{extra}"));
    }
    if read_log {
        use std::io::Read;
        let metadata = fs::symlink_metadata(&log).map_err(|e| format!("调试脚本未生成日志：{e}"))?;
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 65_536 {
            return Err("调试日志必须是最多 64 KiB 的普通文件".into());
        }
        let mut data = Vec::new();
        fs::File::open(&log).and_then(|file| file.take(65_537).read_to_end(&mut data))
            .map_err(|e| format!("无法读取调试日志：{e}"))?;
        if data.is_empty() || data.len() > 65_536 {
            return Err("调试日志为空或超过 64 KiB".into());
        }
        return Ok(String::from_utf8_lossy(&data).into_owned());
    }
    Ok(format!("µVision 调试进程已退出（{elapsed:.1}s）。请查看项目预配置的调试日志确认脚本结果。\n{extra}"))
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
        name: "keil_project_init",
        desc: "从完整 Keil 模板创建独立项目目录，保留相对布局，返回新 .uvprojx 路径",
        props: &[("template", "模板根目录绝对路径"), ("destination", "不存在的新目录绝对路径"), ("project_file", "模板内 .uvprojx 相对路径")],
        f: workflow::project_init,
    },
    ToolDef {
        name: "keil_serial_read",
        desc: "从 Windows COM 读取原始字节，返回 Base64 或 UTF-8，最多 64 KiB；8N1",
        props: &[("port", "如 COM3"), ("baud", "波特率，默认 115200"), ("duration_ms", "采集时长，默认 1000，最大 15000"), ("format", "base64（默认）或 utf8")],
        f: workflow::serial_read,
    },
    ToolDef {
        name: "keil_pid_analyze",
        desc: "分析通用控制回路的单次阶跃 CSV，返回超调、误差和观测整定时间",
        props: &[("csv", "UTF-8 CSV 文本，表头 time_s,setpoint,measurement"), ("file", "同格式 CSV 文件绝对路径，与 csv 二选一")],
        f: workflow::pid_analyze,
    },


    ToolDef {
        name: "keil_doctor",
        desc: "检查 Keil 环境：UV4.exe 可执行文件、MCP 服务状态、配置路径（工程一律由调用参数给出）",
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
        props: &[("project", ".uvprojx 路径（必填）"), ("target", "Target 名（可省）")],
        f: tool_project,
    },
    ToolDef {
        name: "keil_build",
        desc: "增量编译，完整返回全部错误与警告 + Code/RO/RW/ZI 尺寸 + 产物路径（不截断，便于 AI 一次定位全部问题）",
        props: &[
            ("project", ".uvprojx 路径（必填，不读环境变量）"),
            ("target", "Target 名"),
            ("timeout", "超时秒数，默认 600"),
        ],
        f: tool_build,
    },
    ToolDef {
        name: "keil_rebuild",
        desc: "全量重新编译（UV4 -r），错误与警告同样完整返回",
        props: &[("project", ".uvprojx（必填）"), ("target", "Target"), ("timeout", "超时秒数，默认 600")],
        f: tool_rebuild,
    },
    ToolDef {
        name: "keil_clean",
        desc: "清理中间文件（UV4 -c）",
        props: &[("project", ".uvprojx（必填）"), ("target", "Target"), ("timeout", "超时秒数，默认 600")],
        f: tool_clean,
    },
    ToolDef {
        name: "keil_errors",
        desc: "把编译日志解析成结构化错误：错误/警告逐条完整列出（文件、行、列、错误码、原文），并给出文件/错误码聚合",
        props: &[
            ("project", ".uvprojx（必填）"),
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
            ("file", "源文件路径（绝对，或相对 project 目录）"),
            ("project", ".uvprojx，用于解析相对路径"),
            ("start_line", "起始行"),
            ("end_line", "结束行"),
        ],
        f: tool_sread,
    },
    ToolDef {
        name: "keil_ssearch",
        desc: "在源码里按关键字搜索（不区分大小写）",
        props: &[("pattern", "关键字"), ("path", "根目录"), ("max", "最多条数")],
        f: tool_ssearch,
    },
    ToolDef {
        name: "keil_write",
        desc: "写源码：整文件创建或覆盖，改动前自动备份到 .keil-mcp-backups，保留原编码/换行（新文件默认 UTF-8 BOM + CRLF）；register 为真时把文件登记进 .uvprojx 分组",
        props: &[
            ("project", ".uvprojx，用于解析相对路径与登记"),
            ("file", "目标源文件：绝对路径，或相对工程目录"),
            ("content", "完整文件内容"),
            ("encoding", "keep/utf8/utf8-bom/gbk，默认 keep（新文件 utf8-bom）"),
            ("eol", "keep/crlf/lf，默认 keep（新文件 crlf）"),
            ("register", "true=登记进工程，默认给了 project 就登记"),
            ("group", "目标分组名，默认第一个分组"),
        ],
        f: tool_write,
    },
    ToolDef {
        name: "keil_edit",
        desc: "按行替换源码（省 token 的精确改动）：把 start_line..end_line 换成 new_content，自动备份并保留原编码与换行",
        props: &[
            ("project", ".uvprojx，用于解析相对路径"),
            ("file", "源文件路径"),
            ("start_line", "起始行（1 起）"),
            ("end_line", "结束行（含）"),
            ("new_content", "替换内容，空字符串表示删除这些行"),
        ],
        f: tool_edit,
    },
    ToolDef {
        name: "keil_scaffold",
        desc: "生成带注释的模块骨架：module=头文件+源文件、header、source、main；可自动登记进工程分组，适合从零起新模块",
        props: &[
            ("project", ".uvprojx，用于默认目录与登记"),
            ("dir", "输出目录（绝对路径或相对工程目录）"),
            ("name", "模块名，如 sensor"),
            ("kind", "module/header/source/main，默认 module"),
            ("brief", "一句话模块说明，写进文件头注释"),
            ("group", "登记到哪个分组，默认第一个分组"),
            ("register", "true=登记进工程，默认给了 project 就登记"),
            ("overwrite", "true=允许覆盖已存在文件"),
        ],
        f: tool_scaffold,
    },
    ToolDef {
        name: "keil_requests",
        desc: "读 MCP 请求日志：每次工具调用的时间、工具、成败、耗时、返回字节数与关键路径参数（日志在配置文件同目录 mcp.log）",
        props: &[("tool", "只看某个工具的记录"), ("limit", "最多条数，默认 60")],
        f: tool_requests,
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
        desc: "用 UV4 -d 启动目标预配置的调试会话",
        props: &[
            ("project", ".uvprojx"),
            ("target", "Target"),
            ("breakpoint", "旧参数；请在目标的调试初始化文件中设置断点"),
            ("ini_script", "旧参数；请在目标中设置调试初始化文件"),
            ("debug_log", "INI 脚本预设的日志绝对路径，调用前须不存在"),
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
        desc: "模块依赖分析：扫工程 C/H 的 #include，给被依赖排行、循环引用、孤立头文件、引用了却找不到的头文件",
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
        desc: "编译审查：按错误/警告类型与文件聚合，列出首条错误并给优先级建议（配合 keil_build 使用）",
        props: &[
            ("project", ".uvprojx"),
            ("log_path", "指定日志文件"),
            ("log_content", "直接给日志文本"),
        ],
        f: crate::flow::tool_audit,
    },
    ToolDef {
        name: "keil_review",
        desc: "只读静态复查：扫工程源码报越界拷贝、条件赋值、中断内阻塞调用、动态内存、缺失头文件保护、遗留标记；只报告不修改",
        props: &[
            ("project", ".uvprojx"),
            ("target", "Target"),
            ("max", "每级最多列出条数，默认 60"),
            ("max_files", "最多扫描文件数，默认 400"),
        ],
        f: crate::flow::tool_review,
    },
];

/// 默认走 stdio；本机 HTTP 服务须显式指定 --http。
fn transport(args: impl Iterator<Item = String>) -> Result<Option<u16>, &'static str> {
    let mut args = args;
    let mut http = false;
    let mut port = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--http" if !http => http = true,
            "--port" if port.is_none() => {
                port = Some(args.next()
                    .and_then(|s| s.parse::<u16>().ok())
                    .filter(|n| *n != 0)
                    .ok_or("--port 需要 1 到 65535 之间的整数")?);
            }
            _ => return Err("用法：mcp [--http [--port N]]"),
        }
    }
    if http {
        Ok(Some(port.unwrap_or_else(|| crate::config::Config::load().mcp_port)))
    } else if port.is_some() {
        Err("--port 必须与 --http 一起使用")
    } else {
        Ok(None)
    }
}

pub fn run() -> i32 {
    match transport(std::env::args().skip(2)) {
        Ok(Some(port)) => return crate::httpsrv::serve(port),
        Ok(None) => {}
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    }

    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { return 1 };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_str(&line).unwrap_or_else(Some) {
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                return 1;
            }
        }
    }
    0
}

#[test]
fn validate_transport_flags() {
    let parse = |s: &str| transport(s.split_whitespace().map(str::to_owned));
    assert_eq!(parse(""), Ok(None));
    assert_eq!(parse("--http --port 9876"), Ok(Some(9876)));
    for s in ["--port 2", "--http --port", "--http --port 0", "--http --port 65536", "--foo"] {
        assert!(parse(s).is_err(), "{s}");
    }
}

// ============================================================ GUI 用的小工具

/// 生成可直接粘进 MCP 客户端配置的 JSON 片段。
/// 工程路径不进环境变量：每次调用由客户端在参数里给出。
pub fn client_config(exe: &Path) -> String {
    let exe_s = exe.display().to_string().replace('\\', "\\\\");
    format!(
        "{{\n  \"mcpServers\": {{\n    \"keil\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}",
        exe_s
    )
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
