//! STM32 全流程分析：工程结构分类、Flash/RAM 分区、模块依赖、map 占用排行、编译审查。
//! 五个工具全部只读，不改用户的工程与源码。

use std::path::{Path, PathBuf};

use crate::mcp::{
    find_project, first_tag, fix_malformed_tags, i_arg, parse_log, parse_project, read_lossy,
    s_arg, size_of, tag_values, J, BUILD_LOG,
};

// ---------- 通用小工具 ----------

fn resolve_rel(base: &Path, rel: &str) -> PathBuf {
    let r = PathBuf::from(rel.trim().replace('/', "\\"));
    if r.is_absolute() {
        r
    } else {
        base.join(r)
    }
}

fn sz(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.2} MB", n as f64 / 1048576.0)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{} B", n)
    }
}

fn bar(pct: f64, w: usize) -> String {
    let n = ((pct / 100.0) * w as f64).round() as usize;
    let n = if n > w { w } else { n };
    let mut s = String::new();
    for i in 0..w {
        s.push(if i < n { '#' } else { '-' });
    }
    s
}

/// 解析 uvprojx 的 <Group> → (组名, 文件相对路径列表)
fn parse_group_files(text: &str) -> Vec<(String, Vec<String>)> {
    let t = fix_malformed_tags(text);
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut rest: &str = &t;
    while let Some(i) = rest.find("<Group>") {
        rest = &rest[i + 7..];
        let end = rest.find("</Group>").unwrap_or(rest.len());
        let block = &rest[..end];
        let name = first_tag(block, "GroupName");
        let files = tag_values(block, "FilePath");
        if !name.is_empty() && !files.is_empty() {
            out.push((name, files));
        }
        rest = &rest[end..];
    }
    out
}

/// 以 <FilePath> 为准展开全部文件（相对 uvprojx 目录，去重）
fn all_files(groups: &[(String, Vec<String>)]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for (_, fs) in groups {
        for f in fs {
            if !v.iter().any(|x| x == f) {
                v.push(f.clone());
            }
        }
    }
    v
}

/// 解析 Cpu 字段里的 IRAM/IROM 地址范围 → (名字, 起, 止)
fn parse_cpu_mem(cpu: &str) -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    for tok in cpu.split_whitespace() {
        let open = match tok.find('(') {
            Some(v) => v,
            None => continue,
        };
        let name = &tok[..open];
        if !name.starts_with('I') {
            continue; // 只认 IRAM / IRAM2 / IROM ...
        }
        let inner = tok[open + 1..].trim_end_matches(')');
        let mut it = if inner.contains('-') {
            inner.splitn(2, '-')
        } else {
            inner.splitn(2, ',')
        };
        let s = it.next().unwrap_or("").trim_start_matches("0x").trim_start_matches("0X");
        let e = it.next().unwrap_or("").trim_start_matches("0x").trim_start_matches("0X");
        let sv = u64::from_str_radix(s, 16).ok();
        let ev = u64::from_str_radix(e, 16).ok();
        if let (Some(sv), Some(ev)) = (sv, ev) {
            if ev >= sv {
                out.push((name.to_string(), sv, ev));
            }
        }
    }
    out
}

/// 收集目录（含一层子目录）下所有 .log，按修改时间倒序，最多 8 个
fn collect_logs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Ok(rd2) = std::fs::read_dir(&p) {
                    for e2 in rd2.flatten() {
                        let q = e2.path();
                        let is_log = q
                            .extension()
                            .and_then(|x| x.to_str())
                            .map(|x| x.eq_ignore_ascii_case("log"))
                            .unwrap_or(false);
                        if is_log {
                            if let Ok(md) = std::fs::metadata(&q) {
                                v.push((md.modified().unwrap_or(std::time::UNIX_EPOCH), q));
                            }
                        }
                    }
                }
            } else {
                let is_log = p
                    .extension()
                    .and_then(|x| x.to_str())
                    .map(|x| x.eq_ignore_ascii_case("log"))
                    .unwrap_or(false);
                if is_log {
                    if let Ok(md) = std::fs::metadata(&p) {
                        v.push((md.modified().unwrap_or(std::time::UNIX_EPOCH), p));
                    }
                }
            }
        }
    }
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, p)| p).take(8).collect()
}

/// 在目录里找最近一份含 key 的日志
fn pick_log(dir: &Path, key: &str) -> Option<(PathBuf, String)> {
    for p in collect_logs(dir) {
        let t = read_lossy(&p);
        if t.contains(key) {
            return Some((p, t));
        }
    }
    None
}

fn find_map(proj: &Path, target: &str) -> Option<PathBuf> {
    let dir = proj.parent()?;
    let mut cands: Vec<PathBuf> = Vec::new();
    if !target.is_empty() {
        cands.push(dir.join(target).join(format!("{}.map", target)));
        cands.push(dir.join("Objects").join(format!("{}.map", target)));
        cands.push(dir.join(format!("{}.map", target)));
    }
    for c in cands {
        if c.is_file() {
            return Some(c);
        }
    }
    // 浅扫一层子目录（MDK 默认输出到 <target>/ 或 Objects/）
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let pd = e.path();
            if pd.is_dir() {
                if let Ok(rd2) = std::fs::read_dir(&pd) {
                    for e2 in rd2.flatten() {
                        let f = e2.path();
                        let is_map = f
                            .extension()
                            .and_then(|x| x.to_str())
                            .map(|x| x.eq_ignore_ascii_case("map"))
                            .unwrap_or(false);
                        if is_map {
                            return Some(f);
                        }
                    }
                }
            }
        }
    }
    None
}

// ---------- 1. 工程结构分类 ----------

pub fn tool_inventory(a: &J) -> Result<String, String> {
    let p = find_project(a)?;
    let text = read_lossy(&p);
    let info = parse_project(&p, &s_arg(a, "target"))?;
    let base = p.parent().unwrap_or(Path::new(".")).to_path_buf();
    let groups = parse_group_files(&text);
    let files = all_files(&groups);

    let mut o: Vec<String> = Vec::new();
    o.push(format!("工程   : {}", p.display()));
    o.push(format!(
        "芯片   : {}    源文件 {} 个    分组 {} 个    Target {} 个",
        if info.device.is_empty() { "(未知)" } else { info.device.as_str() },
        files.len(),
        groups.len(),
        info.targets.len()
    ));

    // 按分组
    o.push(String::new());
    o.push("【按分组分类】".to_string());
    let mut gsum: u64 = 0;
    for (g, fs) in &groups {
        let mut s = 0u64;
        for f in fs {
            if let Ok(md) = std::fs::metadata(resolve_rel(&base, f)) {
                s += md.len();
            }
        }
        gsum += s;
        o.push(format!("  {:<32} {:>3} 个   {:>10}", g, fs.len(), sz(s)));
    }
    o.push(format!("  {:<32} {:>3} 个   {:>10}", "（合计去重后）", files.len(), sz(gsum)));

    // 按类型
    let mut exts: Vec<(String, usize, u64)> = Vec::new();
    for f in &files {
        let path = resolve_rel(&base, f);
        let e = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("(无)")
            .to_ascii_lowercase();
        let n = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut hit = false;
        for r in exts.iter_mut() {
            if r.0 == e {
                r.1 += 1;
                r.2 += n;
                hit = true;
                break;
            }
        }
        if !hit {
            exts.push((e, 1, n));
        }
    }
    exts.sort_by(|x, y| y.1.cmp(&x.1));
    o.push(String::new());
    o.push("【按类型分类】".to_string());
    for (e, c, s) in exts.iter().take(8) {
        o.push(format!("  .{:<10} {:>3} 个   {:>10}", e, c, sz(*s)));
    }

    // 按目录（取文件名前的部分）
    let mut dirs: Vec<(String, usize, u64)> = Vec::new();
    for f in &files {
        let rel = f.replace('\\', "/");
        let d = {
            let mut it = rel.rsplitn(2, '/');
            it.next();
            it.next().unwrap_or("(工程根)").to_string()
        };
        let n = std::fs::metadata(resolve_rel(&base, f)).map(|m| m.len()).unwrap_or(0);
        let mut hit = false;
        for r in dirs.iter_mut() {
            if r.0 == d {
                r.1 += 1;
                r.2 += n;
                hit = true;
                break;
            }
        }
        if !hit {
            dirs.push((d, 1, n));
        }
    }
    dirs.sort_by(|x, y| y.1.cmp(&x.1));
    o.push(String::new());
    o.push("【按目录分类】Top 10".to_string());
    for (d, c, s) in dirs.iter().take(10) {
        o.push(format!("  {:<40} {:>3} 个   {:>10}", d, c, sz(*s)));
    }

    // 大文件
    let mut big: Vec<(String, u64)> = files
        .iter()
        .map(|f| {
            let n = std::fs::metadata(resolve_rel(&base, f)).map(|m| m.len()).unwrap_or(0);
            (f.clone(), n)
        })
        .collect();
    big.sort_by(|x, y| y.1.cmp(&x.1));
    o.push(String::new());
    o.push("【体积 Top 8】".to_string());
    for (f, n) in big.iter().take(8) {
        o.push(format!("  {:>10}  {}", sz(*n), f));
    }
    Ok(o.join("\n"))
}

// ---------- 2. Flash / RAM 分区 ----------

pub fn tool_memory(a: &J) -> Result<String, String> {
    let p = find_project(a)?;
    let info = parse_project(&p, &s_arg(a, "target"))?;
    let mems = parse_cpu_mem(&info.cpu);
    let dir = p.parent().unwrap_or(Path::new(".")).to_path_buf();

    // 优先 keil_build.log，其次目录里最近一份含 Program Size 的日志
    let mut used_log: Option<PathBuf> = None;
    let mut size = (0i64, 0i64, 0i64, 0i64);
    let own = dir.join(BUILD_LOG);
    if own.is_file() {
        let t = read_lossy(&own);
        let s0 = size_of(&t);
        if s0.0 + s0.1 + s0.2 + s0.3 > 0 {
            used_log = Some(own);
            size = s0;
        }
    }
    if used_log.is_none() {
        if let Some((lp, t)) = pick_log(&dir, "Program Size:") {
            let s0 = size_of(&t);
            if s0.0 + s0.1 + s0.2 + s0.3 > 0 {
                used_log = Some(lp);
                size = s0;
            }
        }
    }

    let mut o: Vec<String> = Vec::new();
    o.push(format!("工程   : {}", p.display()));
    o.push(format!("芯片   : {}", if info.device.is_empty() { "(未知)" } else { info.device.as_str() }));
    o.push(format!("CPU    : {}", if info.cpu.is_empty() { "(未知)" } else { info.cpu.as_str() }));
    o.push(String::new());

    o.push("【地址分区】".to_string());
    if mems.is_empty() {
        o.push("  工程里没写 IRAM/IROM 地址范围，推算不出容量".to_string());
    }
    let mut rom: u64 = 0;
    let mut ram: u64 = 0;
    for (n, s0, e0) in &mems {
        let cap = e0 - s0 + 1;
        o.push(format!("  {:<6} 0x{:08X} ~ 0x{:08X}   {:>9}", n, s0, e0, sz(cap)));
        if n.starts_with("IROM") {
            rom += cap;
        }
        if n.starts_with("IRAM") {
            ram += cap;
        }
    }

    o.push(String::new());
    if used_log.is_none() {
        o.push("【占用】目录里没有含 Program Size 的编译日志，请先用 keil_build 编译一次".to_string());
        return Ok(o.join("\n"));
    }

    let code_u = if size.0 > 0 { size.0 as u64 } else { 0 };
    let ro_u = if size.1 > 0 { size.1 as u64 } else { 0 };
    let rw_u = if size.2 > 0 { size.2 as u64 } else { 0 };
    let zi_u = if size.3 > 0 { size.3 as u64 } else { 0 };
    let flash_used = code_u + ro_u;
    let ram_used = rw_u + zi_u;

    o.push(format!(
        "【Flash】已用 {}  /  容量 {}",
        sz(flash_used),
        if rom > 0 { sz(rom) } else { "未知".to_string() }
    ));
    if rom > 0 {
        let pct = flash_used as f64 * 100.0 / rom as f64;
        o.push(format!(
            "  [{}] {:.1}%   剩余 {}",
            bar(pct, 26),
            pct,
            sz(rom.saturating_sub(flash_used))
        ));
    }
    o.push(format!("  构成：Code {} + RO-data {}", sz(code_u), sz(ro_u)));

    o.push(format!(
        "【RAM】已用 {}  /  容量 {}",
        sz(ram_used),
        if ram > 0 { sz(ram) } else { "未知".to_string() }
    ));
    if ram > 0 {
        let pct = ram_used as f64 * 100.0 / ram as f64;
        o.push(format!(
            "  [{}] {:.1}%   剩余 {}",
            bar(pct, 26),
            pct,
            sz(ram.saturating_sub(ram_used))
        ));
    }
    o.push(format!("  构成：RW-data {} + ZI-data {}", sz(rw_u), sz(zi_u)));
    if let Some(l) = used_log {
        o.push(String::new());
        o.push(format!("数据来源：{}", l.display()));
    }
    Ok(o.join("\n"))
}

// ---------- 3. 模块依赖（#include 关系） ----------

pub fn tool_modules(a: &J) -> Result<String, String> {
    let p = find_project(a)?;
    let text = read_lossy(&p);
    let base = p.parent().unwrap_or(Path::new(".")).to_path_buf();
    let maxf = i_arg(a, "max_files", 400).max(1) as usize;
    let groups = parse_group_files(&text);

    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for f in all_files(&groups) {
        let path = resolve_rel(&base, &f);
        if let Some(d) = path.parent() {
            if !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_path_buf());
            }
        }
        let e = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if (e == "c" || e == "h" || e == "cpp" || e == "hpp" || e == "cc") && path.is_file() {
            files.push(path);
        }
        if files.len() >= maxf {
            break;
        }
    }
    if files.is_empty() {
        return Err(format!("工程里没有可扫描的 C/H 文件（工程目录 {}）", base.display()));
    }

    // 头文件索引：工程文件所在目录里的 .h/.hpp。
    // Keil 工程一般只列 .c，头文件不在 <Files> 里，必须从磁盘按目录索引。
    let mut disk: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    let mut hdr_total = 0usize;
    for d in &dirs {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let q = e.path();
                let ext = q
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "h" || ext == "hpp" {
                    if let Some(n) = q.file_name().and_then(|x| x.to_str()) {
                        hdr_total += 1;
                        disk.insert(n.to_ascii_lowercase(), q);
                    }
                }
            }
        }
    }
    for f in &files {
        if let Some(n) = f.file_name().and_then(|x| x.to_str()) {
            disk.entry(n.to_ascii_lowercase()).or_insert_with(|| f.clone());
        }
    }

    let mut edges: Vec<(String, String)> = Vec::new();
    let mut refcnt: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut missing: Vec<(String, usize, String)> = Vec::new();
    let mut seen_missing: Vec<String> = Vec::new();
    let all_hdr = index_headers(&base);
    let mut scanned = 0usize;
    for f in &files {
        let txt = match std::fs::read(f) {
            Ok(b) => String::from_utf8_lossy(&b).to_string(),
            Err(_) => continue,
        };
        scanned += 1;
        let me = f.file_name().and_then(|x| x.to_str()).unwrap_or("").to_string();
        for (n, line) in txt.lines().enumerate() {
            let l = line.trim_start();
            if !l.starts_with("#include") {
                continue;
            }
            let mut it = l.match_indices('"');
            let first = it.next();
            let second = it.next();
            let q = match (first, second) {
                (Some((x, _)), Some((y, _))) if y > x + 1 => &l[x + 1..y],
                _ => continue,
            };
            let key = q.rsplit('/').next().unwrap_or(q).to_ascii_lowercase();
            let target = disk.get(&key).or_else(|| all_hdr.get(&key));
            match target {
                Some(target) => {
                    let tn = target
                        .file_name()
                        .and_then(|x| x.to_str())
                        .unwrap_or("")
                        .to_string();
                    if tn.to_ascii_lowercase() != me.to_ascii_lowercase() {
                        edges.push((me.clone(), tn.clone()));
                        *refcnt.entry(tn).or_insert(0) += 1;
                    }
                }
                None => {
                    if !seen_missing.iter().any(|x| x.eq_ignore_ascii_case(&key)) {
                        seen_missing.push(key.clone());
                        missing.push((me.clone(), n + 1, q.to_string()));
                    }
                }
            }
        }
    }

    let mut o: Vec<String> = Vec::new();
    o.push(format!("工程   : {}", p.display()));
    o.push(format!(
        "扫描   : {} 个源文件 + {} 个头文件（按目录索引），得到 {} 条内部依赖",
        scanned,
        hdr_total,
        edges.len()
    ));

    let mut hot: Vec<(String, usize)> = refcnt.iter().map(|(k, v)| (k.clone(), *v)).collect();
    hot.sort_by(|x, y| y.1.cmp(&x.1));
    o.push(String::new());
    o.push("【被依赖最多】Top 12".to_string());
    for (n, c) in hot.iter().take(12) {
        o.push(format!("  {:<28} 被 {} 个文件引用", n, c));
    }

    let mut cyc: Vec<String> = Vec::new();
    for (x, y) in &edges {
        if cyc.len() >= 12 {
            break;
        }
        if x.as_str() < y.as_str() && edges.iter().any(|(c, d)| c == y && d == x) {
            cyc.push(format!("{}  <->  {}", x, y));
        }
    }
    o.push(String::new());
    o.push(format!("【相互依赖】{} 对", cyc.len()));
    if cyc.is_empty() {
        o.push("  无（头文件引用关系是单向的）".to_string());
    }
    for c in &cyc {
        o.push(format!("  {}", c));
    }

    let mut orphan: Vec<String> = Vec::new();
    for (k, path) in disk.iter() {
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "h" && ext != "hpp" {
            continue;
        }
        let used = refcnt.keys().any(|x| x.to_ascii_lowercase() == *k);
        if !used {
            orphan.push(
                path.file_name()
                    .and_then(|x| x.to_str())
                    .unwrap_or("")
                    .to_string(),
            );
        }
    }
    orphan.sort();
    o.push(String::new());
    o.push(format!("【没被任何文件 #include 的头文件】{} 个", orphan.len()));
    for n in orphan.iter().take(10) {
        o.push(format!("  {}", n));
    }
    if orphan.len() > 10 {
        o.push(format!("  ...（其余 {} 个省略）", orphan.len() - 10));
    }
    o.push(String::new());
    o.push(format!(
        "【引用了但找不到的头文件】{} 个（按工程目录递归索引判断，不含编译器的系统包含路径）",
        missing.len()
    ));
    for (f, n, q) in missing.iter().take(15) {
        o.push(format!("  {}:{}  {}", f, n, q));
    }
    if missing.len() > 15 {
        o.push(format!("  ...（其余 {} 个省略）", missing.len() - 15));
    }
    Ok(o.join("\n"))
}

/// 递归索引工程目录下的 .h/.hpp，用于判断引用的头文件是否真的缺失。
fn index_headers(root: &Path) -> std::collections::HashMap<String, PathBuf> {
    let mut m: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut seen = 0usize;
    while let Some((d, depth)) = stack.pop() {
        if depth > 8 || seen > 8000 {
            continue;
        }
        let rd = match std::fs::read_dir(&d) {
            Ok(v) => v,
            Err(_) => continue,
        };
        for e in rd.flatten() {
            let q = e.path();
            seen += 1;
            if q.is_dir() {
                stack.push((q, depth + 1));
                continue;
            }
            let ext = q
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "h" || ext == "hpp" {
                if let Some(n) = q.file_name().and_then(|x| x.to_str()) {
                    m.entry(n.to_ascii_lowercase()).or_insert(q);
                }
            }
        }
    }
    m
}

// ---------- 4. map 占用排行 ----------

pub fn tool_map(a: &J) -> Result<String, String> {
    let p = find_project(a)?;
    let info = parse_project(&p, &s_arg(a, "target"))?;
    let mut t = s_arg(a, "target");
    if t.is_empty() {
        t = info.targets.first().cloned().unwrap_or_default();
    }
    let mp = find_map(&p, &t).ok_or_else(|| {
        format!(
            "没找到 .map 文件，请先用 keil_build 编译一次（默认位置 {}\\<target>\\<target>.map）",
            p.parent().unwrap_or(Path::new(".")).display()
        )
    })?;
    let text = read_lossy(&mp);
    let start = text
        .find("Memory Map of the image")
        .ok_or_else(|| "map 文件里没有 Memory Map 段（链接选项可能没开 Listing）".to_string())?;
    let mut seg: &str = &text[start..];
    if let Some(e) = seg.find("Image Symbol Table") {
        seg = &seg[..e];
    }

    let mut map: std::collections::HashMap<String, (u64, u64, u64, u64)> =
        std::collections::HashMap::new();
    let mut rows = 0usize;
    for line in seg.lines() {
        let s = line.trim();
        if !s.starts_with("0x") {
            continue;
        }
        let tks: Vec<&str> = s.split_whitespace().collect();
        if tks.len() < 5 {
            continue;
        }
        let ti = match tks.iter().position(|x| *x == "Code" || *x == "Data" || *x == "Zero") {
            Some(v) => v,
            None => continue,
        };
        // size = Type 列之前最后一个 0x 值。
        // 兼容两种表：Memory Map（地址, 大小, 类型…）与 Execution Region（执行地址, 加载地址, 大小, 类型…）
        let mut size = 0u64;
        for tk in tks.iter().take(ti) {
            let low = tk.to_ascii_lowercase();
            if low.starts_with("0x") {
                size = u64::from_str_radix(&tk[2..], 16).unwrap_or(0);
            }
        }
        let ty = tks[ti];
        let attr = tks.get(ti + 1).copied().unwrap_or("");
        let obj = tks
            .iter()
            .rev()
            .find(|x| {
                x.ends_with(".o")
                    || x.contains(".o)")
                    || x.ends_with(".l")
                    || x.contains(".l)")
                    || x.ends_with(".a")
            })
            .copied()
            .unwrap_or("?");
        let e = map.entry(obj.to_string()).or_insert((0, 0, 0, 0));
        match ty {
            "Code" => e.0 += size,
            "Data" => {
                if attr == "RO" {
                    e.1 += size;
                } else {
                    e.2 += size;
                }
            }
            "Zero" => e.3 += size,
            _ => {}
        }
        rows += 1;
    }
    if rows == 0 {
        return Err("map 的 Memory Map 段没解析到有效行".to_string());
    }

    let is_lib = |n: &str| n.contains('(') || n.ends_with(".l") || n.ends_with(".a");
    let mut app: Vec<(String, u64, u64, u64, u64)> = Vec::new();
    let mut lib: Vec<(String, u64, u64, u64, u64)> = Vec::new();
    let (mut tc, mut tr, mut tw, mut tz) = (0u64, 0u64, 0u64, 0u64);
    for (k, v) in map.iter() {
        tc += v.0;
        tr += v.1;
        tw += v.2;
        tz += v.3;
        if is_lib(k) {
            lib.push((k.clone(), v.0, v.1, v.2, v.3));
        } else {
            app.push((k.clone(), v.0, v.1, v.2, v.3));
        }
    }
    app.sort_by(|x, y| (y.1 + y.2).cmp(&(x.1 + x.2)));
    lib.sort_by(|x, y| (y.1 + y.2).cmp(&(x.1 + x.2)));

    let mut o: Vec<String> = Vec::new();
    o.push(format!("map    : {}", mp.display()));
    o.push(format!(
        "合计   : Code {}  RO {}  RW {}  ZI {}",
        sz(tc),
        sz(tr),
        sz(tw),
        sz(tz)
    ));

    o.push(String::new());
    o.push("【应用模块 Flash 占用】Top 15".to_string());
    o.push(format!("  {:<26} {:>9} {:>9} {:>9} {:>9}", "模块", "Code", "RO", "RW", "ZI"));
    for (n, c, r, w, z) in app.iter().take(15) {
        o.push(format!("  {:<26} {:>9} {:>9} {:>9} {:>9}", n, sz(*c), sz(*r), sz(*w), sz(*z)));
    }

    let mut byram: Vec<&(String, u64, u64, u64, u64)> = app.iter().collect();
    byram.sort_by(|x, y| (y.3 + y.4).cmp(&(x.3 + x.4)));
    o.push(String::new());
    o.push("【RAM 占用】Top 10".to_string());
    for (n, _, _, w, z) in byram.iter().take(10) {
        o.push(format!("  {:<26} RW {:>8}   ZI {:>8}", n, sz(*w), sz(*z)));
    }

    o.push(String::new());
    o.push(format!(
        "【库文件】{} 个，合计 {}",
        lib.len(),
        sz(lib.iter().map(|x| x.1 + x.2).sum::<u64>())
    ));
    for (n, c, r, _, _) in lib.iter().take(6) {
        o.push(format!("  {:<26} Code {}", n, sz(*c + *r)));
    }
    Ok(o.join("\n"))
}

// ---------- 5. 编译审查 ----------

pub fn tool_audit(a: &J) -> Result<String, String> {
    let p = find_project(a)?;
    let dir = p.parent().unwrap_or(Path::new(".")).to_path_buf();
    let direct = s_arg(a, "log_content");
    let (text, from) = if !direct.is_empty() {
        (direct, "(直接传入)".to_string())
    } else {
        let lp = s_arg(a, "log_path");
        if !lp.is_empty() {
            let path = PathBuf::from(&lp);
            if !path.is_file() {
                return Err(format!("日志不存在：{}", path.display()));
            }
            (read_lossy(&path), path.display().to_string())
        } else {
            let own = dir.join(BUILD_LOG);
            if own.is_file() {
                (read_lossy(&own), own.display().to_string())
            } else if let Some((q, t)) = pick_log(&dir, "Error(s)") {
                (t, q.display().to_string())
            } else {
                return Err(format!(
                    "{} 下没有含 Error(s) 的编译日志，请先用 keil_build 编译一次",
                    dir.display()
                ));
            }
        }
    };
    let info = parse_log(&text);

    let mut codes: Vec<(String, usize, String)> = Vec::new();
    let mut ecodes: Vec<(String, usize, String)> = Vec::new();
    let mut files: Vec<(String, usize, usize)> = Vec::new();
    let mut first: Option<(String, i64, String, String)> = None;
    for d in &info.diags {
        let is_err = !d.sev.to_ascii_lowercase().starts_with('w');
        let key = if d.code.trim().is_empty() {
            d.msg.chars().take(28).collect::<String>()
        } else {
            d.code.trim().to_string()
        };
        bump(if is_err { &mut ecodes } else { &mut codes }, key, &d.msg);
        if is_err && first.is_none() {
            first = Some((d.file.clone(), d.line, d.code.clone(), d.msg.clone()));
        }
        let f = d.file.trim().to_string();
        if f.is_empty() {
            continue;
        }
        match files.iter_mut().find(|r| r.0 == f) {
            Some(r) => {
                if is_err {
                    r.1 += 1
                } else {
                    r.2 += 1
                }
            }
            None => files.push((f, usize::from(is_err), usize::from(!is_err))),
        }
    }
    codes.sort_by(|x, y| y.1.cmp(&x.1));
    ecodes.sort_by(|x, y| y.1.cmp(&x.1));
    files.sort_by(|x, y| (y.1 + y.2).cmp(&(x.1 + x.2)));

    let mut o: Vec<String> = Vec::new();
    o.push(format!("日志   : {}", from));
    o.push(format!("结果   : {} 个错误 / {} 个警告", info.errors, info.warnings));
    o.push(String::new());
    o.push("【错误类型】Top 10".to_string());
    if ecodes.is_empty() {
        o.push("  没有编译错误".to_string());
    }
    for (k, c, m) in ecodes.iter().take(10) {
        let mm: String = m.chars().take(52).collect();
        o.push(format!("  {:<10} ×{:<3} {}", k, c, mm));
    }
    if let Some((f, l, code, m)) = &first {
        let mm: String = m.chars().take(60).collect();
        o.push(format!("  首条：{}({}) {} {}", f, l, code, mm));
    }
    o.push(String::new());
    o.push("【警告类型】Top 10".to_string());
    if codes.is_empty() {
        o.push("  没有警告".to_string());
    }
    for (k, c, m) in codes.iter().take(10) {
        let mm: String = m.chars().take(52).collect();
        o.push(format!("  {:<10} ×{:<3} {}", k, c, mm));
    }
    o.push(String::new());
    o.push(format!("【文件热点】{} 个文件有诊断，Top 10", files.len()));
    for (f, e, w) in files.iter().take(10) {
        o.push(format!("  错误 {:<3} 警告 {:<3} {}", e, w, f));
    }
    o.push(String::new());
    if info.errors > 0 {
        o.push("【结论】编译未通过：先用 keil_errors 逐条定位、keil_explain 查错误码，错误清零后再收敛警告".to_string());
    } else if info.warnings > 0 {
        o.push(format!(
            "【结论】编译通过，有 {} 个警告。先处理量最多的类型（未使用变量/隐式声明最常见），再用 keil_review 做一次静态复查",
            info.warnings
        ));
    } else {
        o.push("【结论】零错误零警告，可再用 keil_review 做静态复查".to_string());
    }
    Ok(o.join("\n"))
}

fn bump(list: &mut Vec<(String, usize, String)>, key: String, msg: &str) {
    if let Some(r) = list.iter_mut().find(|r| r.0 == key) {
        r.1 += 1;
    } else {
        list.push((key, 1, msg.to_string()));
    }
}

// ---------- 6. 只读静态复查 ----------

#[derive(Clone)]
struct Finding {
    sev: u8, // 2 严重 / 1 警告 / 0 提示
    rule: &'static str,
    line: usize,
    code: String,
}

fn sev_tag(s: u8) -> &'static str {
    match s {
        2 => "严重",
        1 => "警告",
        _ => "提示",
    }
}

/// 去掉行注释，跳过字符串与字符字面量里的 `//`。
fn code_part(line: &str) -> &str {
    let b = line.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i + 1 < b.len() {
        let c = b[i];
        if let Some(q) = quote {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == b'"' || c == b'\'' {
            quote = Some(c);
            i += 1;
            continue;
        }
        if c == b'/' && b[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

/// `name(` 形式的调用，前面不能紧挨标识符字符，避免命中 `my_strcpy` 之类。
fn calls(code: &str, name: &str) -> bool {
    let b = code.as_bytes();
    let mut from = 0;
    while let Some(i) = code[from..].find(name) {
        let at = from + i;
        let before_ok = at == 0 || {
            let c = b[at - 1];
            !(c.is_ascii_alphanumeric() || c == b'_')
        };
        let mut j = at + name.len();
        while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
            j += 1;
        }
        if before_ok && j < b.len() && b[j] == b'(' {
            return true;
        }
        from = at + name.len();
    }
    false
}

/// `if (x = 1)` 这类把比较写成赋值的经典缺陷。
fn assign_in_if(code: &str) -> bool {
    let b = code.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if (b[i] == b'i' || b[i] == b'w') && b[i + 1] == b'f' {
            let before_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
            let mut j = i + 2;
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if before_ok && j < b.len() && b[j] == b'(' {
                let mut depth = 0i32;
                let mut k = j;
                while k < b.len() {
                    match b[k] {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        b'=' => {
                            let prev = if k > 0 { b[k - 1] } else { b' ' };
                            let next = if k + 1 < b.len() { b[k + 1] } else { b' ' };
                            let cmp = matches!(prev, b'=' | b'!' | b'<' | b'>');
                            let op = matches!(prev, b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^');
                            if !cmp && !op && next != b'=' {
                                return true;
                            }
                        }
                        _ => {}
                    }
                    k += 1;
                }
            }
        }
        i += 1;
    }
    false
}

/// 找出中断服务函数与外设回调的函数体行号区间，用于「中断里做阻塞调用」检查。
fn isr_ranges(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let c = code_part(lines[i]);
        let head = c.contains("_IRQHandler(") || c.contains("_Handler(") || c.contains("_Callback(");
        if head {
            let mut depth = 0i32;
            let mut started = false;
            let mut j = i;
            while j < lines.len() {
                for ch in code_part(lines[j]).chars() {
                    if ch == '{' {
                        depth += 1;
                        started = true;
                    } else if ch == '}' {
                        depth -= 1;
                    }
                }
                if started && depth <= 0 {
                    break;
                }
                j += 1;
            }
            if started {
                out.push((i, j.min(lines.len() - 1)));
                i = j;
            }
        }
        i += 1;
    }
    out
}

fn review_text(text: &str, is_header: bool) -> Vec<Finding> {
    let lines: Vec<&str> = text.lines().collect();
    let isr = isr_ranges(&lines);
    let mut out: Vec<Finding> = Vec::new();
    let push = |out: &mut Vec<Finding>, sev: u8, rule: &'static str, line: usize, code: &str| {
        out.push(Finding {
            sev,
            rule,
            line,
            code: code.trim().chars().take(72).collect(),
        });
    };
    for (n, raw) in lines.iter().enumerate() {
        let upper = raw.to_ascii_uppercase();
        if upper.contains("TODO") || upper.contains("FIXME") || upper.contains("XXX") {
            push(&mut out, 0, "遗留标记", n + 1, raw.trim());
        }
        let code = code_part(raw);
        let t = code.trim();
        if t.is_empty() {
            continue;
        }
        if calls(code, "strcpy")
            || calls(code, "strcat")
            || calls(code, "sprintf")
            || calls(code, "vsprintf")
            || calls(code, "gets")
        {
            push(&mut out, 2, "字符串拷贝未限制长度，可能越界", n + 1, t);
        }
        if assign_in_if(code) {
            push(&mut out, 2, "条件表达式里出现赋值，疑似把 == 写成 =", n + 1, t);
        }
        if calls(code, "malloc") || calls(code, "calloc") || calls(code, "realloc") || calls(code, "free") {
            push(&mut out, 1, "动态内存分配，嵌入式里易碎片化", n + 1, t);
        }
        if t.starts_with("#include") && t.contains(".c\"") {
            push(&mut out, 1, "在 C 文件里包含 .c 实现，容易出现重复定义", n + 1, t);
        }
        let in_isr = isr.iter().any(|(a, b)| n >= *a && n <= *b);
        if in_isr
            && (calls(code, "HAL_Delay")
                || calls(code, "osDelay")
                || calls(code, "vTaskDelay")
                || calls(code, "printf")
                || calls(code, "malloc"))
        {
            push(&mut out, 2, "中断/回调里使用阻塞或不可重入调用", n + 1, t);
        }
        if t.starts_with("goto ") {
            push(&mut out, 0, "goto 跳转，确认没有跨资源释放路径", n + 1, t);
        }
        let upper = raw.to_ascii_uppercase();
        if upper.contains("TODO") || upper.contains("FIXME") || upper.contains("XXX") {
            push(&mut out, 0, "遗留标记", n + 1, raw.trim());
        }
    }
    if is_header {
        let guard = lines
            .iter()
            .take(24)
            .any(|l| l.trim_start().starts_with("#pragma once") || l.trim_start().starts_with("#ifndef"));
        if !guard && !text.trim().is_empty() {
            out.push(Finding {
                sev: 1,
                rule: "头文件没有 #pragma once 或 #ifndef 保护",
                line: 1,
                code: String::new(),
            });
        }
    }
    out
}

pub fn tool_review(a: &J) -> Result<String, String> {
    let p = find_project(a)?;
    let text = read_lossy(&p);
    let base = p.parent().unwrap_or(Path::new(".")).to_path_buf();
    let max = i_arg(a, "max", 60).clamp(1, 400) as usize;
    let maxf = i_arg(a, "max_files", 400).max(1) as usize;
    let groups = parse_group_files(&text);

    let mut files: Vec<PathBuf> = Vec::new();
    for f in all_files(&groups) {
        let path = resolve_rel(&base, &f);
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if (ext == "c" || ext == "h" || ext == "cpp" || ext == "hpp" || ext == "cc") && path.is_file() {
            files.push(path);
        }
        if files.len() >= maxf {
            break;
        }
    }
    if files.is_empty() {
        return Err(format!(
            "工程里没有可审查的 C/H 文件（工程目录 {}）",
            base.display()
        ));
    }

    let mut rows: Vec<(String, Finding)> = Vec::new();
    let mut total_lines = 0usize;
    let mut scanned = 0usize;
    for f in &files {
        let txt = match std::fs::read(f) {
            Ok(b) => String::from_utf8_lossy(&b).to_string(),
            Err(_) => continue,
        };
        scanned += 1;
        total_lines += txt.lines().count();
        let name = f
            .strip_prefix(&base)
            .ok()
            .map(|x| x.display().to_string())
            .unwrap_or_else(|| f.display().to_string());
        let is_header = matches!(
            f.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),
            "h" | "hpp"
        );
        for fd in review_text(&txt, is_header) {
            rows.push((name.clone(), fd));
        }
    }

    rows.sort_by(|x, y| {
        y.1.sev
            .cmp(&x.1.sev)
            .then_with(|| x.0.cmp(&y.0))
            .then_with(|| x.1.line.cmp(&y.1.line))
    });
    let severe = rows.iter().filter(|r| r.1.sev == 2).count();
    let warn = rows.iter().filter(|r| r.1.sev == 1).count();
    let hint = rows.iter().filter(|r| r.1.sev == 0).count();

    let mut o: Vec<String> = Vec::new();
    o.push(format!("工程   : {}", p.display()));
    o.push(format!(
        "扫描   : {} 个源文件，{} 行（只读，不写任何文件）",
        scanned, total_lines
    ));
    o.push(format!("结果   : 严重 {} / 警告 {} / 提示 {}", severe, warn, hint));
    for sev in [2u8, 1, 0] {
        let group: Vec<&(String, Finding)> = rows.iter().filter(|r| r.1.sev == sev).collect();
        if group.is_empty() {
            continue;
        }
        o.push(String::new());
        o.push(format!("【{}】{} 条", sev_tag(sev), group.len()));
        for (file, fd) in group.iter().take(max) {
            if fd.code.is_empty() {
                o.push(format!("  {}:{}  {}", file, fd.line, fd.rule));
            } else {
                o.push(format!(
                    "  {}:{}  {}\n        {}",
                    file, fd.line, fd.rule, fd.code
                ));
            }
        }
        if group.len() > max {
            o.push(format!("  ...（其余 {} 条省略，调大 max 可全部输出）", group.len() - max));
        }
    }
    o.push(String::new());
    if severe > 0 {
        o.push("【结论】先用 keil_sread 看严重项上下文，确认后自行修改；本工具只报告，不改源码".to_string());
    } else if warn > 0 {
        o.push("【结论】没有严重项，按警告逐项确认；本工具只报告，不改源码".to_string());
    } else {
        o.push("【结论】未发现规则内的常见缺陷，仍需结合 keil_build 与硬件实测".to_string());
    }
    Ok(o.join("\n"))
}
#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn flags_bounded_copy_and_condition_assignment() {
        let src = "void f(char *s){\r\n  strcpy(buf, s);\r\n  if (x = 1) { }\r\n}\r\n";
        let f = review_text(src, false);
        assert!(f.iter().any(|x| x.rule.contains("越界")));
        assert!(f.iter().any(|x| x.rule.contains("赋值")));
    }

    #[test]
    fn comparison_is_not_an_assignment() {
        let src = "int f(int x){ if (x == 1) { return 0; } if (x >= 2) { return 1; } if (x != 3) { return 2; } return 3; }\n";
        assert!(review_text(src, false).is_empty());
    }

    #[test]
    fn blocking_call_inside_handler_is_severe() {
        let src = "void EXTI0_IRQHandler(void)\n{\n  HAL_Delay(10);\n}\n\nvoid ok(void)\n{\n  HAL_Delay(10);\n}\n";
        let f = review_text(src, false);
        assert_eq!(f.iter().filter(|x| x.rule.contains("中断")).count(), 1);
        assert!(f.iter().any(|x| x.sev == 2));
    }

    #[test]
    fn header_without_guard_is_reported() {
        let f = review_text("int add(int a, int b);\n", true);
        assert!(f.iter().any(|x| x.rule.contains("保护")));
        let g = review_text("#pragma once\nint add(int a, int b);\n", true);
        assert!(g.is_empty());
    }

    #[test]
    fn comment_and_identifier_prefix_are_ignored() {
        let src = "// strcpy(buf, s);\nvoid f(void){ my_strcpy(a, b); }\n";
        assert!(review_text(src, false).is_empty());
    }

    #[test]
    fn marker_inside_comment_is_reported() {
        let src = "int x;\n// TODO: 换成 DMA\n";
        let f = review_text(src, false);
        assert!(f.iter().any(|x| x.rule.contains("遗留") && x.sev == 0));
    }
}
