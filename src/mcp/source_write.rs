//! 源码写入：整文件写入、行级替换、模块骨架生成，以及把新文件登记进 .uvprojx。
//!
//! 三条硬规则：
//! 1. 改之前先在源文件旁 `.keil-mcp-backups` 留一份原始字节备份；
//! 2. 能无损往返才写（原文件编码必须能重新编码出同样的字节）；
//! 3. 写入前后校验文件未被外部改动，发现变化就放弃替换，不覆盖别人的修改。
use super::{find_project, s_arg, J};
use crate::enc::SourceEncoding;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static WRITE: Mutex<()> = Mutex::new(());

fn lock() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    WRITE.lock().map_err(|_| "上次写入异常，需重启服务".to_string())
}

// ---------------------------------------------------------------- 路径与编码

fn resolve_path(a: &J, file: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(file.trim());
    if p.is_absolute() {
        return Ok(p);
    }
    let proj = s_arg(a, "project");
    if !proj.is_empty() {
        if let Some(dir) = PathBuf::from(proj).parent() {
            return Ok(dir.join(&p));
        }
    }
    std::env::current_dir()
        .map(|d| d.join(&p))
        .map_err(|e| format!("无法解析相对路径：{e}"))
}

enum Enc {
    Keep,
    Utf8,
    Utf8Bom,
    Gbk,
}

fn enc_arg(a: &J) -> Result<Enc, String> {
    match s_arg(a, "encoding").to_ascii_lowercase().as_str() {
        "" | "keep" => Ok(Enc::Keep),
        "utf8" => Ok(Enc::Utf8),
        "utf8-bom" | "utf8bom" | "utf-8-bom" => Ok(Enc::Utf8Bom),
        "gbk" | "gb2312" => Ok(Enc::Gbk),
        other => Err(format!("encoding 只支持 keep / utf8 / utf8-bom / gbk，收到 {other}")),
    }
}

fn detect_eol(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn eol_arg(a: &J, fallback: &'static str) -> Result<&'static str, String> {
    match s_arg(a, "eol").to_ascii_lowercase().as_str() {
        "" | "keep" => Ok(fallback),
        "crlf" => Ok("\r\n"),
        "lf" => Ok("\n"),
        other => Err(format!("eol 只支持 keep / crlf / lf，收到 {other}")),
    }
}

/// 把任意换行统一成目标换行；只动换行，不动其它字符。
fn normalize_eol(text: &str, eol: &str) -> String {
    let lf = text.replace("\r\n", "\n").replace('\r', "\n");
    if eol == "\n" {
        lf
    } else {
        lf.replace('\n', "\r\n")
    }
}

fn enc_name(e: SourceEncoding) -> &'static str {
    match e {
        SourceEncoding::Utf8 => "UTF-8",
        SourceEncoding::Utf8Bom => "UTF-8 BOM",
        SourceEncoding::Utf16Le => "UTF-16 LE",
        SourceEncoding::Utf16Be => "UTF-16 BE",
        SourceEncoding::Gbk => "GBK",
    }
}

fn eol_name(s: &str) -> &'static str {
    if s == "\r\n" {
        "CRLF"
    } else {
        "LF"
    }
}

// ---------------------------------------------------------------- 备份与原子替换

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// 先备份原始字节，再以临时文件 + 改名的方式替换；替换前复核文件未被外部改动。
fn save(path: &Path, original: &[u8], output: &[u8]) -> io::Result<PathBuf> {
    let parent = path.parent().unwrap_or(Path::new("."));
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请指定符号链接指向的真实文件",
        ));
    }
    let dir = parent.join(".keil-mcp-backups");
    fs::create_dir_all(&dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let id = format!("{name}.{}.{stamp}", std::process::id());
    let backup = dir.join(format!("{id}.bak"));
    write_new(&backup, original)?;
    let tmp = parent.join(format!(".{id}.tmp"));
    write_new(&tmp, output)?;
    if fs::read(path)? != original {
        let _ = fs::remove_file(&tmp);
        return Err(io::Error::other("写入期间文件已被外部修改，已取消替换"));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(backup)
}

fn content_arg(a: &J) -> Result<String, String> {
    match a.get("content") {
        Some(J::Str(s)) if !s.contains('\0') => Ok(s.clone()),
        _ => Err("content 必须是文本（允许空字符串，不能含 NUL）".into()),
    }
}

// ---------------------------------------------------------------- 写整份源码

pub fn tool_write(a: &J) -> Result<String, String> {
    let file = s_arg(a, "file");
    if file.trim().is_empty() {
        return Err("缺少 file 参数".into());
    }
    let content = content_arg(a)?;
    let enc = enc_arg(a)?;
    let path = resolve_path(a, &file)?;
    let _guard = lock()?;

    if !path.exists() {
        let eol = eol_arg(a, "\r\n")?;
        let chosen = match enc {
            Enc::Utf8 => SourceEncoding::Utf8,
            Enc::Gbk => SourceEncoding::Gbk,
            // 新文件默认带 BOM：µVision 编辑器对中文注释最稳
            Enc::Keep | Enc::Utf8Bom => SourceEncoding::Utf8Bom,
        };
        if let Some(dir) = path.parent() {
            if !dir.exists() {
                if a.get("create_dirs").map(|v| matches!(v, J::Bool(false))).unwrap_or(false) {
                    return Err(format!("目录不存在：{}", dir.display()));
                }
                fs::create_dir_all(dir).map_err(|e| format!("建目录失败：{e}"))?;
            }
        }
        let text = normalize_eol(&content, eol);
        let bytes = chosen
            .encode(&text)
            .ok_or_else(|| format!("内容无法用 {} 表示，换 encoding 再试", enc_name(chosen)))?;
        write_new(&path, &bytes).map_err(|e| format!("写入失败：{e}"))?;
        let mut o = vec![format!(
            "已创建 {}\n{} 行 · {} · {} · {} 字节",
            path.display(),
            text.lines().count(),
            enc_name(chosen),
            eol_name(eol),
            bytes.len()
        )];
        note_registration(&mut o, a, &path, true);
        return Ok(o.join("\n"));
    }

    let original = fs::read(&path).map_err(|e| format!("读取失败：{e}"))?;
    let (current, old_text) = SourceEncoding::read(&original)
        .ok_or("原文件含二进制数据或无法无损解码，未修改（可先另存为 UTF-8）")?;
    let target = match enc {
        Enc::Keep => current,
        Enc::Utf8 => SourceEncoding::Utf8,
        Enc::Utf8Bom => SourceEncoding::Utf8Bom,
        Enc::Gbk => SourceEncoding::Gbk,
    };
    let eol = eol_arg(a, detect_eol(&old_text))?;
    let text = normalize_eol(&content, eol);
    if text == old_text {
        let mut o = vec![format!("内容没有变化：{}", path.display())];
        note_registration(&mut o, a, &path, false);
        return Ok(o.join("\n"));
    }
    let output = target
        .encode(&text)
        .ok_or_else(|| format!("内容无法用 {} 表示，换 encoding 再试", enc_name(target)))?;
    let backup = save(&path, &original, &output).map_err(|e| format!("备份或写入失败：{e}"))?;
    let mut o = vec![format!(
        "已写入 {}\n{} → {} 行 · {} · {} · {} 字节\n备份 {}",
        path.display(),
        old_text.lines().count(),
        text.lines().count(),
        enc_name(target),
        eol_name(eol),
        output.len(),
        backup.display()
    )];
    note_registration(&mut o, a, &path, false);
    Ok(o.join("\n"))
}

/// 登记失败不能把"已经写成功"的调用报成失败：改成附在结果里的提醒，AI 可以按提示重试。
fn note_registration(o: &mut Vec<String>, a: &J, file: &Path, was_new: bool) {
    match register_if_asked(a, file, was_new) {
        Ok(Some(s)) => o.push(s),
        Ok(None) => {}
        Err(e) => o.push(format!("⚠ 已写入，但没登记进工程：{e}\n  可再传 register:true 重试。")),
    }
}

fn register_if_asked(a: &J, file: &Path, was_new: bool) -> Result<Option<String>, String> {
    let on = match a.get("register") {
        Some(J::Bool(b)) => *b,
        _ => was_new && !s_arg(a, "project").is_empty(),
    };
    if !on {
        return Ok(None);
    }
    let proj = find_project(a)?;
    let group = s_arg(a, "group");
    add_source(&proj, file, &group).map(Some)
}

// ---------------------------------------------------------------- 行级替换

fn line_number(a: &J, key: &str) -> Result<usize, String> {
    match a.get(key) {
        Some(J::Num(n)) if n.fract() == 0.0 && *n > 0.0 => Ok(*n as usize),
        Some(J::Str(s)) => s
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("{key} 必须为正整数")),
        _ => Err(format!("{key} 必须为正整数")),
    }
}

fn eol(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

fn replace_lines(text: &str, start: usize, end: usize, new: &str) -> Result<(String, usize), String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    if start == 0 || end < start || end > lines.len() {
        return Err(format!("行号范围 {start}..{end} 非法（文件共 {} 行）", lines.len()));
    }
    let selected = &lines[start - 1..end];
    let default = selected
        .iter()
        .chain(lines.iter())
        .map(|s| eol(s))
        .find(|s| !s.is_empty())
        .unwrap_or("\n");
    let tail = eol(lines[end - 1]);
    let mut out = lines[..start - 1].concat();
    let mut count = 0;
    for line in new.lines() {
        if count > 0 {
            let sep = selected
                .get(count - 1)
                .map(|s| eol(s))
                .filter(|s| !s.is_empty());
            out.push_str(sep.unwrap_or(default));
        }
        out.push_str(line);
        count += 1;
    }
    if count != 0 {
        out.push_str(tail);
    } else if tail.is_empty() && start > 1 {
        out.truncate(out.len() - eol(lines[start - 2]).len());
    }
    out.extend(lines[end..].iter().copied());
    Ok((out, count))
}

pub fn tool_edit(a: &J) -> Result<String, String> {
    let start = line_number(a, "start_line")?;
    let end = line_number(a, "end_line")?;
    let new = match a.get("new_content") {
        Some(J::Str(s)) if !s.contains('\0') => s.clone(),
        _ => return Err("new_content 必须是有效文本（空字符串表示删除这些行）".into()),
    };
    let file = s_arg(a, "file");
    if file.trim().is_empty() {
        return Err("缺少 file 参数".into());
    }
    let path = resolve_path(a, &file)?;
    if !path.is_file() {
        return Err(format!("文件不存在：{}", path.display()));
    }
    let _guard = lock()?;
    let original = fs::read(&path).map_err(|e| format!("读取源码失败：{e}"))?;
    let (encoding, text) = SourceEncoding::read(&original)
        .ok_or("文件含二进制数据或无法无损解码，未修改")?;
    let (edited, n) = replace_lines(&text, start, end, &new)?;
    let output = encoding
        .encode(&edited)
        .ok_or("新内容无法用原文件编码表示，未修改")?;
    let backup = save(&path, &original, &output).map_err(|e| format!("备份或写入失败：{e}"))?;
    Ok(format!(
        "已改 {}\n替换 {} 行（原 {}..{}）\n备份 {}",
        path.display(),
        n,
        start,
        end,
        backup.display()
    ))
}

// ---------------------------------------------------------------- 工程登记

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn file_type(path: &Path) -> u8 {
    match path
        .extension()
        .map(|x| x.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
        .as_str()
    {
        "s" | "asm" => 2,
        "cpp" | "cc" | "cxx" => 8,
        "h" | "hpp" => 5,
        _ => 1,
    }
}

fn relative_path(base: &Path, target: &Path) -> Option<String> {
    let b = base.canonicalize().ok()?;
    let t = target.canonicalize().ok()?;
    let bc: Vec<_> = b.components().collect();
    let tc: Vec<_> = t.components().collect();
    if tc.len() <= bc.len() {
        return None;
    }
    for i in 0..bc.len() {
        let x = bc[i].as_os_str().to_string_lossy().to_ascii_lowercase();
        let y = tc[i].as_os_str().to_string_lossy().to_ascii_lowercase();
        if x != y {
            return None;
        }
    }
    let rest: Vec<String> = tc[bc.len()..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    Some(rest.join("\\"))
}

fn group_ranges(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut rest = 0;
    while let Some(i) = text[rest..].find("<Group>") {
        let start = rest + i;
        let Some(j) = text[start..].find("</Group>") else { break };
        let end = start + j + "</Group>".len();
        let name = super::tag_values(&text[start..end], "GroupName")
            .first()
            .cloned()
            .unwrap_or_default();
        out.push((start, end, name));
        rest = end;
    }
    out
}

fn insert_file(text: &str, group: &str, name: &str, rel: &str, ftype: u8) -> Result<(String, String), String> {
    if text.to_ascii_lowercase().contains(&format!("<filepath>{}</filepath>", rel.to_ascii_lowercase())) {
        return Ok((text.to_string(), String::new()));
    }
    let ranges = group_ranges(text);
    let want = group.trim();
    let hit = if want.is_empty() {
        ranges.first().cloned()
    } else {
        ranges
            .iter()
            .find(|r| r.2.trim().eq_ignore_ascii_case(want))
            .cloned()
    };
    let Some((gstart, gend, gname)) = hit else {
        let names: Vec<String> = ranges.iter().map(|r| r.2.clone()).filter(|s| !s.is_empty()).collect();
        return Err(format!(
            "找不到分组「{}」，工程里现有分组：{}",
            if want.is_empty() { "(无)" } else { want },
            if names.is_empty() { "(无)".into() } else { names.join(" / ") }
        ));
    };
    let block = &text[gstart..gend];
    let at = match block.find("</Files>") {
        Some(k) => gstart + k,
        None => match block.find("</Group>") {
            Some(k) => gstart + k,
            None => return Err("工程分组结构异常，未修改".into()),
        },
    };
    let entry = format!(
        "        <File>\n          <FileName>{}</FileName>\n          <FileType>{}</FileType>\n          <FilePath>{}</FilePath>\n        </File>\n      ",
        xml_escape(name),
        ftype,
        xml_escape(rel)
    );
    let mut out = String::with_capacity(text.len() + entry.len());
    out.push_str(&text[..at]);
    out.push_str(&entry);
    out.push_str(&text[at..]);
    Ok((out, gname))
}

pub fn add_source(project: &Path, file: &Path, group: &str) -> Result<String, String> {
    let base = project.parent().unwrap_or(Path::new("."));
    let rel = relative_path(base, file)
        .ok_or_else(|| format!("{} 不在工程目录内，无法写相对路径", file.display()))?;
    let raw = fs::read(project).map_err(|e| format!("读工程失败：{e}"))?;
    let bom = raw.starts_with(b"\xef\xbb\xbf");
    let text = super::read_lossy(project);
    let name = file
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .ok_or("文件名无效")?;
    let (updated, gname) = insert_file(&text, group, &name, &rel, file_type(file))?;
    if updated == text {
        return Ok(format!("已在工程中：{rel}"));
    }
    let mut bytes = updated.into_bytes();
    if bom {
        bytes = [b"\xef\xbb\xbf".as_slice(), &bytes].concat();
    }
    let backup = save(project, &raw, &bytes).map_err(|e| format!("写工程失败：{e}"))?;
    Ok(format!(
        "已登记进工程分组「{}」：{}（备份 {}）",
        if gname.trim().is_empty() { "(默认)" } else { gname.trim() },
        rel,
        backup.display()
    ))
}

// ---------------------------------------------------------------- 模块骨架

fn safe_name(a: &J, key: &str) -> Result<String, String> {
    let n = s_arg(a, key);
    if n.is_empty() {
        return Err(format!("缺少 {key} 参数"));
    }
    if !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(format!("{key} 只能含字母、数字、下划线、短横线"));
    }
    Ok(n)
}

fn guard(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect::<String>()
        + "_H"
}

fn header_text(name: &str, brief: &str) -> String {
    format!(
        "/**\n * @file    {name}.h\n * @brief   {brief}\n * @note    由 Keil5 Toolbox 生成；TODO 处按实际需求补全。\n */\n#ifndef {g}\n#define {g}\n\n#ifdef __cplusplus\nextern \"C\" {{\n#endif\n\n#include <stdint.h>\n\n/* TODO: 在此声明对外接口与数据结构 */\nvoid {fn_name}_init(void);\n\n#ifdef __cplusplus\n}}\n#endif\n\n#endif /* {g} */\n",
        name = name,
        brief = brief,
        g = guard(name),
        fn_name = name.replace('-', "_")
    )
}

fn source_text(name: &str, brief: &str) -> String {
    format!(
        "/**\n * @file    {name}.c\n * @brief   {brief}\n * @note    由 Keil5 Toolbox 生成；TODO 处按实际需求补全。\n */\n#include \"{name}.h\"\n\nvoid {fn_name}_init(void)\n{{\n    /* TODO: 初始化时钟、引脚与外设参数 */\n}}\n",
        name = name,
        brief = brief,
        fn_name = name.replace('-', "_")
    )
}

fn main_text() -> String {
    "/**\n * @file    main.c\n * @brief   程序入口\n * @note    由 Keil5 Toolbox 生成；TODO 处按芯片与外设补全。\n */\n\n#include <stdint.h>\n\nint main(void)\n{\n    /* TODO: 时钟、GPIO、外设初始化 */\n\n    while (1)\n    {\n        /* TODO: 主循环 */\n    }\n}\n".to_string()
}

pub fn tool_scaffold(a: &J) -> Result<String, String> {
    let kind = {
        let k = s_arg(a, "kind").to_ascii_lowercase();
        if k.is_empty() { "module".to_string() } else { k }
    };
    let brief = {
        let b = s_arg(a, "brief");
        if b.is_empty() { "模块说明".to_string() } else { b }
    };
    let dir = {
        let d = s_arg(a, "dir");
        if !d.is_empty() {
            resolve_path(a, &d)?
        } else {
            let proj = s_arg(a, "project");
            if proj.is_empty() {
                return Err("缺 dir：要么给绝对目录，要么给 project 让新文件落在工程目录".into());
            }
            PathBuf::from(proj).parent().unwrap_or(Path::new(".")).to_path_buf()
        }
    };
    fs::create_dir_all(&dir).map_err(|e| format!("建目录失败：{e}"))?;

    let mut planned: Vec<(PathBuf, String)> = Vec::new();
    if kind == "main" {
        planned.push((dir.join("main.c"), main_text()));
    } else {
        let name = safe_name(a, "name")?;
        if matches!(kind.as_str(), "module" | "header") {
            planned.push((dir.join(format!("{name}.h")), header_text(&name, &brief)));
        }
        if matches!(kind.as_str(), "module" | "source") {
            planned.push((dir.join(format!("{name}.c")), source_text(&name, &brief)));
        }
        if planned.is_empty() {
            return Err("kind 只支持 module / header / source / main".into());
        }
    }

    let overwrite = matches!(a.get("overwrite"), Some(J::Bool(true)));
    let mut exist: Vec<String> = Vec::new();
    for (p, _) in &planned {
        if p.exists() {
            exist.push(p.display().to_string());
        }
    }
    if !exist.is_empty() && !overwrite {
        return Err(format!(
            "目标已存在，未写入：{}\n需要覆盖请传 overwrite:true，或改用 keil_write",
            exist.join("、")
        ));
    }

    let _guard = lock()?;
    let eol = eol_arg(a, "\r\n")?;
    let mut o = Vec::new();
    for (p, body) in &planned {
        let bytes = SourceEncoding::Utf8Bom
            .encode(&normalize_eol(body, eol))
            .ok_or("模板编码失败")?;
        if p.exists() {
            let original = fs::read(p).map_err(|e| format!("读取失败：{e}"))?;
            let backup = save(p, &original, &bytes).map_err(|e| format!("覆盖失败：{e}"))?;
            o.push(format!("覆盖 {}（备份 {}）", p.display(), backup.display()));
        } else {
            write_new(p, &bytes).map_err(|e| format!("写入失败：{e}"))?;
            o.push(format!("创建 {}（{} 字节）", p.display(), bytes.len()));
        }
    }

    let mut reg = Vec::new();
    let want_reg = match a.get("register") {
        Some(J::Bool(b)) => *b,
        _ => !s_arg(a, "project").is_empty(),
    };
    if want_reg {
        let proj = find_project(a)?;
        let group = s_arg(a, "group");
        for (p, _) in &planned {
            match add_source(&proj, p, &group) {
                Ok(s) => reg.push(s),
                Err(e) => reg.push(format!("{} 未登记：{e}", p.display())),
            }
        }
    }
    o.extend(reg);
    Ok(o.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("k5-write-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn args(pairs: &[(&str, J)]) -> J {
        J::Obj(pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect())
    }

    #[test]
    fn create_then_overwrite_keeps_bom_and_backs_up() {
        let dir = tmp("create");
        let f = dir.join("app.c");
        let p = f.display().to_string();
        let msg = tool_write(&args(&[
            ("file", J::Str(p.clone())),
            ("content", J::Str("/** 注释 */\r\nint main(void){return 0;}\r\n".into())),
        ]))
        .unwrap();
        assert!(msg.starts_with("已创建"));
        assert!(fs::read(&f).unwrap().starts_with(b"\xef\xbb\xbf"));

        tool_write(&args(&[
            ("file", J::Str(p)),
            ("content", J::Str("int main(void){return 1;}".into())),
        ]))
        .unwrap();
        let after = fs::read(&f).unwrap();
        assert!(after.starts_with(b"\xef\xbb\xbf"));
        assert_eq!(
            String::from_utf8(after[3..].to_vec()).unwrap(),
            "int main(void){return 1;}"
        );
        let backups = fs::read_dir(dir.join(".keil-mcp-backups")).unwrap().count();
        assert_eq!(backups, 1);
    }

    #[test]
    fn edit_keeps_mixed_line_endings() {
        let dir = tmp("edit");
        let f = dir.join("m.c");
        fs::write(&f, "first\r\nold\r\nlast\r\n").unwrap();
        tool_edit(&args(&[
            ("file", J::Str(f.display().to_string())),
            ("start_line", J::Num(2.0)),
            ("end_line", J::Num(2.0)),
            ("new_content", J::Str("新的\n第二行".into())),
        ]))
        .unwrap();
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            "first\r\n新的\r\n第二行\r\nlast\r\n"
        );
    }

    #[test]
    fn registers_new_file_once() {
        let dir = tmp("uvprojx");
        let proj = dir.join("app.uvprojx");
        fs::write(
            &proj,
            "<?xml version=\"1.0\"?>\n<Project>\n  <Groups>\n    <Group>\n      <GroupName>App</GroupName>\n      <Files>\n        <File>\n          <FileName>main.c</FileName>\n          <FileType>1</FileType>\n          <FilePath>main.c</FilePath>\n        </File>\n      </Files>\n    </Group>\n  </Groups>\n</Project>\n",
        )
        .unwrap();
        let src = dir.join("sensor.c");
        fs::write(&src, "x").unwrap();
        let msg = add_source(&proj, &src, "App").unwrap();
        assert!(msg.contains("App"));
        let text = fs::read_to_string(&proj).unwrap();
        assert!(text.contains("<FileName>sensor.c</FileName>"));
        assert!(text.contains("<FilePath>sensor.c</FilePath>"));
        assert!(add_source(&proj, &src, "App").unwrap().contains("已在工程中"));
        assert_eq!(fs::read_to_string(&proj).unwrap(), text);
        let before = text.matches("<File>").count();
        assert_eq!(before, 2);
    }

    #[test]
    fn scaffold_writes_pair_with_comments() {
        let dir = tmp("scaffold");
        let msg = tool_scaffold(&args(&[
            ("name", J::Str("sensor".into())),
            ("dir", J::Str(dir.display().to_string())),
            ("brief", J::Str("温湿度采集".into())),
        ]))
        .unwrap();
        assert!(msg.contains("sensor.c"));
        let h = fs::read_to_string(dir.join("sensor.h")).unwrap();
        assert!(h.contains("#ifndef SENSOR_H"));
        assert!(h.contains("温湿度采集"));
        let c = fs::read_to_string(dir.join("sensor.c")).unwrap();
        assert!(c.contains("sensor_init"));
    }
}
