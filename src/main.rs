//! keil-zh — 通用、可撤销的 Windows 桌面程序界面汉化工具（等长覆盖，不改文件结构）
//!
//! 不带参数 = 图形界面（双击时走这里）；带参数 = 命令行，供脚本/自动化使用。
#![windows_subsystem = "windows"]
// Win32 声明与备用绘制函数里有一部分当前没用到（例如给老系统留的兼容路径），
// 保留声明比反复删改更安全，所以整体允许 dead_code。
#![allow(dead_code)]

#[macro_use]
mod out;
mod compat;
mod config;
mod dict;
mod enc;
mod flow;
mod gui;
mod httpsrv;
mod lit;
mod gbk;
mod mcp;
mod patch;
mod pe;
mod reg;
mod res;
mod sha256;
mod telemetry;
mod ui;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const DEFAULT_TARGET: &str = r"C:\Keil_v5\UV4\UV4.exe";
const EMBEDDED_DICT: &str = include_str!("../dict/keil_mdk.tsv");

/// 跑一个命令并把 stdout 收回来（失败返回 None，不打印任何东西）。
/// GUI 子系统下必须带 CREATE_NO_WINDOW，否则每次探测都会闪一个黑框。
fn run_capture(prog: &str, args: &[&str]) -> Option<String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd.output().ok()?;
    if !out.status.success() && out.stdout.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// 从 `"C:\path\UV4.exe" "%1"` 这类字符串里抠出 exe 路径
fn exe_from_command_line(s: &str) -> Option<PathBuf> {
    let s = s.trim();
    let cand = if let Some(rest) = s.strip_prefix('"') {
        rest.split('"').next()?.to_string()
    } else {
        s.split_whitespace().next()?.to_string()
    };
    let p = PathBuf::from(cand);
    if p.is_file() && p.extension().map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false) {
        Some(p)
    } else {
        None
    }
}

/// 自动定位 µVision 的 UV4.exe：
/// 环境变量 → 各盘常见安装路径（最快） → 运行中的进程 → 注册表打开命令
fn detect_target() -> Option<PathBuf> {
    for key in ["UV4_PATH", "KEIL_UV4"] {
        if let Ok(v) = std::env::var(key) {
            let p = PathBuf::from(v.trim());
            if p.is_file() {
                return Some(p);
            }
        }
    }

    // 1) 常见安装位置（含非 C 盘）：纯文件系统检查，毫秒级
    let subs = [
        r"Keil_v5\UV4\UV4.exe",
        r"Keil\UV4\UV4.exe",
        r"Program Files\Keil_v5\UV4\UV4.exe",
        r"Program Files (x86)\Keil_v5\UV4\UV4.exe",
        r"Program Files\Keil\UV4\UV4.exe",
        r"Program Files (x86)\Keil\UV4\UV4.exe",
    ];
    for letter in b'C'..=b'Z' {
        let drive = format!("{}:\\", letter as char);
        if !Path::new(&drive).exists() {
            continue;
        }
        for sub in subs {
            let p = PathBuf::from(format!("{}{}", drive, sub));
            if p.is_file() {
                return Some(p);
            }
        }
    }

    // 2) 正在运行的 µVision（用户多半开着）
    if let Some(out) = run_capture(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "(Get-Process UV4 -ErrorAction SilentlyContinue | Select-Object -First 1).Path",
        ],
    ) {
        for line in out.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let p = PathBuf::from(line);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    // 3) 注册表：文件关联 / 应用程序打开命令
    for key in [
        r"HKEY_CLASSES_ROOT\Applications\UV4.exe\shell\open\command",
        r"HKEY_CLASSES_ROOT\.uvprojx\shell\open\command",
        r"HKEY_CLASSES_ROOT\.uvproj\shell\open\command",
        r"HKEY_CLASSES_ROOT\.uvmpw\shell\open\command",
    ] {
        if let Some(out) = run_capture("reg", &["query", key, "/ve"]) {
            for line in out.lines() {
                if line.contains("REG_SZ") || line.contains("REG_EXPAND_SZ") {
                    let val = line.splitn(3, "REG_").nth(1).unwrap_or("");
                    let val = val.splitn(2, ' ').nth(1).unwrap_or("");
                    if let Some(p) = exe_from_command_line(val) {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

struct Args {
    cmd: String,
    dpi_sub: Option<String>,
    target: PathBuf,
    target_explicit: bool,
    dicts: Vec<PathBuf>,
    filter: Option<String>,
    limit: usize,
    out: Option<PathBuf>,
    dry_run: bool,
    force: bool,
    verbose: bool,
    strict: bool,
    only: bool,
    raw_scan: bool,
    offsets: Vec<usize>,
    no_menu: bool,
    only_str: bool,
    skip_file: Option<PathBuf>,
    no_registry: bool,
    state_off: bool,
    state_on: bool,
}

/// 当前程序名（用户可能把它改名成「Keil汉化.exe」，帮助里就跟着变）
fn prog() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.file_stem()
                .map(|s| s.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "Keil汉化".to_string())
}

fn usage() -> String {
    USAGE.replace("keil-cn", &prog()).replace("{version}", VERSION)
}

const USAGE: &str = r#"Keil5 Toolbox {version}  ·  by humu
可撤销的 Windows 界面汉化工具（等长覆盖，随时还原）

双击启动图形界面。拖入 exe 或使用 --target 指定程序。

用法:
  keil-cn                                图形界面
  keil-cn status                         查看目标文件状态
  keil-cn apply [--dry-run] [--verbose]  汉化（首次自动备份原版）
  keil-cn revert                         从备份还原为原版
  keil-cn verify                         逐字节核对：只改了字符串、没动代码
  keil-cn dpi on|off|status              开启/关闭/查看 DPI 兼容（消除菜单残影）
  keil-cn list  [--filter 词] [--limit N] 列出 exe 里所有可翻译的界面字符串
  keil-cn export --out 文件.tsv           导出翻译模板
  keil-cn check                          检查字典哪些条目在本 exe 里真正命中
  keil-cn state [--off|--on]             查看/挂起/恢复 µVision 的菜单布局缓存
  keil-cn mcp                            MCP 服务（stdio，20 个工具）
  keil-cn mcp --http [--port 8787]       仅本机 HTTP，POST /mcp
  keil-cn --version                      显示版本

参数:
  --target <路径>   要处理的 exe，默认自动识别（环境变量 > 常见路径 > 运行中的 µVision > 注册表）
  --dict  <路径>    额外字典（TSV：英文<TAB>中文），可重复，覆盖内置条目
  --dry-run         apply 只统计命中，不写文件
  --no-registry     apply / revert 仅处理目标文件及备份，不修改菜单缓存
  --force           备份与当前文件不一致时，强制以当前文件作为新的“原版”
  --verbose         打印每一条命中的替换明细
  --all             连 .rdata 里的字面量一起扫（实验性，可能让工程文件读不出来，慎用）
  --limit <N>       list 输出上限，默认 300

dpi 是什么:
  µVision 这类老 MFC 程序没有声明 DPI 感知，在 150% 缩放的屏幕上会被系统做整窗位图拉伸，
  偶尔出现“菜单里显示整个窗口镜像”的残影。给它打上 HIGHDPIAWARE 就按物理像素绘制，
  残影消失，代价是界面会小一圈。开关只写 HKCU 的 AppCompatFlags\Layers 一个值，随时可撤。

说明:
  本工具只改目标 exe 里的界面字符串（等长覆盖），程序仍从原路径启动，快捷方式不用动；
  首次汉化会把原版备份成 <exe>.keilcn-bak，revert 可回到字节级原版。
"#;

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        cmd: String::new(),
        dpi_sub: None,
        target: PathBuf::from(DEFAULT_TARGET),
        target_explicit: false,
        dicts: Vec::new(),
        filter: None,
        limit: 300,
        out: None,
        dry_run: false,
        force: false,
        verbose: false,
        // 默认就只改资源段：.rdata 里的字面量被 XML 工程解析器用到过，
        // 改了会让 µVision 报 "error occurred while reading the project file"
        strict: true,
        only: false,
        raw_scan: false,
        offsets: Vec::new(),
        no_menu: false,
        only_str: false,
        skip_file: None,
        no_registry: false,
        state_off: false,
        state_on: false,
    };
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        let next = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            argv.get(*i)
                .cloned()
                .ok_or_else(|| format!("参数 {} 缺少值", arg))
        };
        match arg {
            "-V" | "--version" => a.cmd = "version".into(),
            "-h" | "--help" | "help" => {
                a.cmd = "help".into();
            }
            "--target" | "-t" => {
                a.target = PathBuf::from(next(&mut i)?);
                a.target_explicit = true;
            }
            "--dict" | "-d" => a.dicts.push(PathBuf::from(next(&mut i)?)),
            "--filter" | "-f" => a.filter = Some(next(&mut i)?),
            "--limit" => a.limit = next(&mut i)?.parse().unwrap_or(300),
            "--out" | "-o" => a.out = Some(PathBuf::from(next(&mut i)?)),
            "--dry-run" => a.dry_run = true,
            "--force" => a.force = true,
            "--verbose" | "-v" => a.verbose = true,
            "--strict" => a.strict = true,
            "--all" => a.strict = false, // 老版本行为：连 .rdata 字面量一起扫（有风险）
            "--only" => a.only = true,
            "--raw-scan" => a.raw_scan = true,
            "--no-menu" => a.no_menu = true,
            "--only-str" => a.only_str = true,
            "--skip-file" => a.skip_file = Some(PathBuf::from(next(&mut i)?)),
            "--no-registry" => a.no_registry = true,
            "--off" => a.state_off = true,
            "--on" => a.state_on = true,
            "--offset" => {
                let v = next(&mut i)?;
                let s = v.trim_start_matches("0x").trim_start_matches("0X");
                a.offsets.push(
                    usize::from_str_radix(s, 16).map_err(|_| format!("偏移不是十六进制：{}", v))?,
                );
            }
            other => {
                if other.starts_with('-') {
                    return Err(format!("未知参数：{}", other));
                }
                // 把 UV4.exe 直接拖到本工具上：参数就是个路径
                let p = PathBuf::from(other);
                if p.is_file() && p.extension().map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false) {
                    a.target = p;
                    a.target_explicit = true;
                } else if a.cmd.is_empty() {
                    a.cmd = other.to_string();
                } else if a.cmd == "dpi" && a.dpi_sub.is_none() {
                    // dpi on / dpi off / dpi status
                    a.dpi_sub = Some(other.to_lowercase());
                } else {
                    return Err(format!("多余参数：{}", other));
                }
            }
        }
        i += 1;
    }
    if a.no_registry && !matches!(a.cmd.as_str(), "apply" | "revert") {
        return Err("--no-registry 仅适用于 apply 或 revert".into());
    }
    if a.dry_run && a.cmd != "apply" {
        return Err("--dry-run 仅适用于 apply".into());
    }
    if a.cmd.is_empty() {
        a.cmd = if a.target_explicit { "gui" } else { "help" }.into();
    }
    Ok(a)
}

fn load_dict(paths: &[PathBuf], only: bool) -> Result<dict::Dict, String> {
    let mut d = if only {
        dict::Dict::parse("")
    } else {
        dict::Dict::parse(EMBEDDED_DICT)
    };
    // 工具自己所在目录里的附加字典：把 zh.tsv 放在 exe 旁边就能覆盖译文，
    // 不用会命令行也能改词条（通用性）。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["zh.tsv", "keil_zh.tsv", "keil_mdk.tsv"] {
                let p = dir.join(name);
                if p.is_file() {
                    if let Ok(text) = enc::read_text(&p) {
                        d.merge(dict::Dict::parse(&text));
                    }
                }
            }
        }
    }
    for p in paths {
        // enc::read_text 会自动认 UTF-8 / UTF-8 BOM / UTF-16 / GBK(ANSI)
        let text = enc::read_text(p)
            .map_err(|e| format!("读不到字典 {}：{}", p.display(), e))?;
        d.merge(dict::Dict::parse(&text));
    }
    Ok(d)
}


fn is_uv4(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("UV4.exe"))
}

fn main() -> ExitCode {
    out::init();
    // 不带参数 = 图形界面；带参数 = 命令行（脚本/自动化照旧）
    if std::env::args().nth(1).is_none() {
        let target = detect_target().unwrap_or_else(|| PathBuf::from(DEFAULT_TARGET));
        let d = load_dict(&[], false).unwrap_or_else(|_| dict::Dict::parse(EMBEDDED_DICT));
        let code = gui::run(target, d, false);
        return ExitCode::from(code as u8);
    }
    // MCP 模式：AI 客户端用管道拉起本进程，走 stdin/stdout 说 JSON-RPC，绝不能往 stdout 打别的东西
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        return ExitCode::from(mcp::run() as u8);
    }
    let mut a = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            gui::attach_console();
            sayeln!("参数错误：{}\n\n{}", e, usage());
            return ExitCode::from(2);
        }
    };

    if a.cmd != "gui" {
        gui::attach_console();
    }
    match a.cmd.as_str() {
        "version" => {
            sayln!("Keil5 Toolbox {}", VERSION);
            return ExitCode::SUCCESS;
        }
        "help" => {
            sayln!("{}", usage());
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    // 没显式给 --target 时自动找 µVision
    if !a.target_explicit {
        if let Some(p) = detect_target() {
            a.target = p;
        }
    }

    let d = match load_dict(&a.dicts, a.only) {
        Ok(d) => d,
        Err(e) => {
            sayeln!("{}", e);
            return ExitCode::from(2);
        }
    };

    let code = match a.cmd.as_str() {
        "gui" => gui::run(a.target, d, a.target_explicit),
        "status" => match patch::status(&a.target) {
            Ok(s) => {
                sayln!("{}", s);
                0
            }
            Err(e) => {
                sayeln!("出错：{}", e);
                1
            }
        },
        "verify" => match patch::verify(
            &a.target,
            &d,
            a.strict,
            a.raw_scan,
            a.no_menu,
            a.only_str,
        ) {
            Ok((ok, s)) => {
                sayln!("{}", s);
                if ok {
                    0
                } else {
                    4
                }
            }
            Err(e) => {
                sayeln!("校验出错：{}", e);
                1
            }
        },
        "list" => match pe::Pe::load(&a.target) {
            Ok(pe) => {
                sayln!("{}", patch::list_strings(&pe, &d, a.filter.as_deref(), a.limit));
                0
            }
            Err(e) => {
                sayeln!("读取 {} 失败：{}", a.target.display(), e);
                1
            }
        },
        "export" => {
            let out = match &a.out {
                Some(o) => o.clone(),
                None => {
                    sayeln!("export 需要 --out 指定输出文件");
                    return ExitCode::from(2);
                }
            };
            match pe::Pe::load(&a.target) {
                Ok(pe) => match patch::export_tsv(&pe, &out, &d) {
                    Ok(n) => {
                        sayln!("已导出 {} 行到 {}", n, out.display());
                        0
                    }
                    Err(e) => {
                        sayeln!("写文件失败：{}", e);
                        1
                    }
                },
                Err(e) => {
                    sayeln!("读取 {} 失败：{}", a.target.display(), e);
                    1
                }
            }
        }
        "apply" => {
            if !a.dry_run {
                sayln!("== {} apply ==\n目标: {}", prog(), a.target.display());
            }
            let skip_list: Vec<usize> = match &a.skip_file {
                Some(p) => enc::read_text(p)
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| {
                        let s = l.trim().trim_start_matches('\u{feff}');
                        if s.is_empty() || s.starts_with('#') {
                            return None;
                        }
                        usize::from_str_radix(
                            s.trim_start_matches("0x").trim_start_matches("0X"),
                            16,
                        )
                        .ok()
                    })
                    .collect(),
                None => Vec::new(),
            };
            match patch::apply(
                &a.target,
                &d,
                a.dry_run,
                a.force,
                a.strict,
                a.raw_scan,
                a.no_menu,
                a.only_str,
                &a.offsets,
                &skip_list,
            ) {
                Ok((outcome, plan, stats)) => {
                    match outcome {
                        patch::ApplyOutcome::Refused(msg) => {
                            sayeln!("\n已拒绝执行：\n{}", msg);
                            return ExitCode::from(3);
                        }
                        patch::ApplyOutcome::Patched { hits, .. } => {
                            sayln!("\n资源块解析：菜单 {}/{}  对话框 {}/{}  字符串表 {}/{}（成功/总数）",
                                stats.menu_ok, stats.menu_ok + stats.menu_bad,
                                stats.dlg_ok, stats.dlg_ok + stats.dlg_bad,
                                stats.str_ok, stats.str_ok + stats.str_bad);
                            sayln!("字典条目：{} 条", d.len());
                            sayln!(
                                "命中替换：{} 条{}",
                                hits,
                                if a.dry_run { "（dry-run，未写入）" } else { "" }
                            );
                            sayln!(
                                "跳过：超长 {} 条 / 格式串 {} 条 / 类名 {} 条 / 译文相同 {} 条",
                                plan.too_long, plan.format_str, plan.class_like, plan.identical
                            );
                            if plan.smuggle_fail > 0 {
                                sayln!(
                                    "编码：{} 条译文的字符无法表示成 GBK 字节，已跳过（改个说法即可）",
                                    plan.smuggle_fail
                                );
                            }
                            if plan.accel_dropped > 0 || plan.skipped > 0 {
                                sayln!(
                                    "折中：{} 条因槽位不够去掉加速键(&X) / {} 条按排除清单跳过",
                                    plan.accel_dropped, plan.skipped
                                );
                            }
                            if plan.dup_skipped > 0 {
                                sayln!(
                                    "撞名：{} 条译文与已用菜单名重复，保留英文（避免 µVision 顶层菜单重名报错）",
                                    plan.dup_skipped
                                );
                            }
                            if a.dry_run {
                                sayln!("预览完成，未写入目标文件。");
                            }

                            if a.verbose {
                                sayln!("\n--- 明细 ---");
                                for h in &plan.hits {
                                    // 字符串表里存的是"GBK 走私形态"，打印时翻译回人看的中文
                                    let shown = if h.kind == "string" {
                                        gbk::un_native(&h.replacement)
                                    } else {
                                        h.replacement.clone()
                                    };
                                    sayln!(
                                        "{:>9}  {:<13} {:?} -> {:?}   [{}]",
                                        format!("0x{:X}", h.off),
                                        h.kind,
                                        h.original,
                                        shown,
                                        h.block
                                    );
                                }
                            }

                            if !plan.missing.is_empty() {
                                sayln!("\n--- 字典里还缺的界面文字（前 30 条，可用 export 补齐）---");
                                for t in plan.missing.iter().take(30) {
                                    sayln!("  {}", t);
                                }
                                sayln!("  共缺 {} 条", plan.missing.len());
                            }

                            // 菜单改成中文后，µVision 里那份“英文菜单布局缓存”会把旧名字当成
                            // 自定义项目重新贴到菜单栏上，表现为菜单项重复、下拉框空白/串到工程窗口。
                            // 处理办法：把缓存子键整体改名挂起（不删除），revert 时原样改回来。
                            if !a.dry_run && !a.no_registry && is_uv4(&a.target) {
                                match reg::suspend() {
                                    Ok(n) if n > 0 => sayln!(
                                        "菜单缓存：{} 项英文布局缓存已挂起（revert 会原样恢复）",
                                        n
                                    ),
                                    Ok(_) => {}
                                    Err(e) => sayln!("菜单缓存挂起失败（不影响汉化，但菜单可能重影）：{}", e),
                                }
                            }
                        }
                    }
                    0
                }
                Err(e) => {
                    sayeln!("出错：{}", e);
                    1
                }
            }
        }
        "revert" => match patch::revert(&a.target) {
            Ok(s) => {
                sayln!("{}", s);
                // 把 apply 时挂起的菜单布局缓存键名改回来（只改回原名，内容一个字节没动）
                if a.no_registry || !is_uv4(&a.target) {
                    return ExitCode::SUCCESS;
                }
                match reg::restore() {
                    Ok(n) if n > 0 => sayln!("菜单缓存：{} 项已恢复原名", n),
                    Ok(_) => {}
                    Err(e) => sayln!("菜单缓存恢复失败：{}", e),
                }
                0
            }
            Err(e) => {
                sayeln!("出错：{}", e);
                1
            }
        },
        "dpi" => {
            let sub = a.dpi_sub.clone().unwrap_or_else(|| "status".to_string());
            match sub.as_str() {
                "on" | "enable" | "1" => match compat::set_dpi(&a.target, true) {
                    Ok(true) => {
                        ui::ok_line(&format!(
                            "已为 {} 开启 DPI 兼容（HIGHDPIAWARE）",
                            a.target.display()
                        ));
                        ui::tip("重启 µVision 生效；界面会按 100% 绘制，150% 屏上小一圈。");
                        0
                    }
                    Ok(false) => {
                        ui::ok_line("本来就已经开启，无需改动。");
                        0
                    }
                    Err(e) => {
                        ui::error(&format!("失败：{}", e));
                        1
                    }
                },
                "off" | "disable" | "0" => match compat::set_dpi(&a.target, false) {
                    Ok(true) => {
                        ui::ok_line(&format!(
                            "已关闭 {} 的 DPI 兼容，恢复系统缩放",
                            a.target.display()
                        ));
                        ui::tip("重启 µVision 生效。");
                        0
                    }
                    Ok(false) => {
                        ui::ok_line("本来就没有开启，无需改动。");
                        0
                    }
                    Err(e) => {
                        ui::error(&format!("失败：{}", e));
                        1
                    }
                },
                "status" | "show" | "" => {
                    let on = compat::dpi_enabled(&a.target);
                    ui::kv("目标", &a.target.display().to_string());
                    ui::kv(
                        "DPI",
                        &if on {
                            ui::dot(0, "已启用 DPI 兼容")
                        } else {
                            ui::dot(2, "未启用")
                        },
                    );
                    ui::kv("层值", &compat::describe(&a.target));
                    0
                }
                other => {
                    ui::error(&format!("dpi 只接受 on / off / status，收到：{}", other));
                    2
                }
            }
        }
        "state" => {
            if a.state_off {
                match reg::suspend() {
                    Ok(n) => sayln!("已挂起菜单布局缓存 {} 项。", n),
                    Err(e) => {
                        sayeln!("挂起失败：{}", e);
                        return ExitCode::from(1);
                    }
                }
            }
            if a.state_on {
                match reg::restore() {
                    Ok(n) => sayln!("已恢复菜单布局缓存 {} 项。", n),
                    Err(e) => {
                        sayeln!("恢复失败：{}", e);
                        return ExitCode::from(1);
                    }
                }
            }
            say!("{}", reg::status());
            0
        }
        "check" => match pe::Pe::load(&a.target) {
            Ok(pe) => {
                let (hit, miss) = patch::check_dict(&pe, &d);
                sayln!("字典条目 {} 条，其中 {} 条在本 exe 中命中。", d.len(), hit);
                if !miss.is_empty() {
                    sayln!("\n未命中（拼写不一致或该 exe 无此文字，可忽略）：");
                    for k in miss.iter().take(a.limit) {
                        sayln!("  {}", k);
                    }
                    if miss.len() > a.limit {
                        sayln!("  ...（共 {} 条）", miss.len());
                    }
                }
                0
            }
            Err(e) => {
                sayeln!("读取 {} 失败：{}", a.target.display(), e);
                1
            }
        },
        other => {
            sayeln!("未知命令：{}\n\n{}", other, usage());
            2
        }
    };
    ExitCode::from(code as u8)
}





