//! Backup / patch / restore. Every write is an in-place, equal-length overwrite:
//! no resource block sizes change, so the exe stays structurally identical.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::dict::{self, Dict};
use crate::gbk;
use crate::pe::Pe;
use crate::res::{self, Enc};
use crate::sha256;

pub struct Hit {
    pub off: usize,
    pub units: usize,
    pub original: String,
    pub replacement: String,
    /// 备用译法（通常是去掉加速键 `(&X)` 的版本）：
    /// 整块重排腾不出空间时先退到它，而不是整条放弃
    pub alt: Option<String>,
    pub kind: &'static str,
    pub block: String,
    pub prefix_off: Option<usize>,
    /// 落在某个"整块重排"的 RT_STRING 块里：由 BlockEdit 统一写入，不再单条覆盖
    pub in_block: bool,
}

/// 一个 RT_STRING 块的完整新镜像。
///
/// 为什么需要它：`RT_STRING` 块内部是 `[WORD 长度][字符…]` 的**打包**序列，
/// 一条译文变长就必须把后面的全部串往后挪，单条等长覆盖做不到。好在中文普遍
/// 比英文短，整块重排后总长通常反而更小，于是"&File → 文件(&F)"这种
/// 保留 Alt+F 的标准写法就能落地。
#[derive(Default)]
pub struct BlockEdit {
    pub block: String,
    pub off: usize,
    pub size: usize,
    pub image: Vec<u8>,
}

#[derive(Default)]
pub struct Plan {
    pub hits: Vec<Hit>,
    pub blocks: Vec<BlockEdit>,
    pub too_long: usize,
    pub format_str: usize,
    pub identical: usize,
    pub class_like: usize,
    pub missing: Vec<String>,
    pub skipped: usize,
    /// 槽位放不下 `(&X)`、只能退化成不带加速键的条目数
    pub accel_dropped: usize,
    /// 因译文重名而保留英文的条目数
    pub dup_skipped: usize,
    /// 被其它语言的同名资源块滤掉（只改 µVision 真正加载的 0x0409）
    pub other_lang: usize,
    /// 译文里有 GBK 表示不了的字符，无法走私成字节，只能跳过
    pub smuggle_fail: usize,
    /// 整块重排放不下、被降级回英文的条目数
    pub block_skipped: usize,
}

/// never translate these as whole strings: they are window class names, and a
/// renamed class makes CreateWindow/Dialog creation fail (instant crash)
const DANGER: &[&str] = &[
    "button",
    "static",
    "edit",
    "combobox",
    "listbox",
    "scrollbar",
    "comboboxex32",
    "syslistview32",
    "systreeview32",
    "systabcontrol32",
    "sysheader32",
    "syspager",
    "richedit20a",
    "richedit20w",
    "msctls_progress32",
    "msctls_trackbar32",
    "msctls_updown32",
    "msctls_statusbar32",
    "msctls_hotkey32",
    "msctls_toolbar",
    "mfcbutton",
    "afxcontrolbar",
];

pub fn backup_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(".keilcn-bak");
    PathBuf::from(s)
}

pub fn backup_sha_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(".keilcn-bak.sha256");
    PathBuf::from(s)
}

pub fn file_sha(path: &Path) -> io::Result<String> {
    Ok(sha256::hex_of(&fs::read(path)?))
}

/// 写一个"可能正在运行中"的 exe。
///
/// 直接 `OpenOptions::write` 会被拒绝（映像已映射），但 Windows 允许**重命名**
/// 正在运行的 exe：于是把原文件挪到一边、把新内容写到原位置，进程继续用旧句柄，
/// 下次启动就读到新文件。任一步失败都会把原文件挪回来，不会留下半个 exe。
fn write_replacing(target: &Path, data: &[u8]) -> io::Result<()> {
    let name = target
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "target.exe".to_string());
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp = dir.join(format!("{}.keilcn-new", name));
    // 旧文件用唯一名，避免上次运行残留挡路（残留是允许的，进程退出后可手动删）
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let old = dir.join(format!("{}.keilcn-old.{}", name, stamp));

    let _ = fs::remove_file(&tmp);
    fs::write(&tmp, data)?;

    if let Err(e) = fs::rename(target, &old) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    match fs::rename(&tmp, target) {
        Ok(()) => {
            // 删不掉就留着，不影响使用
            let _ = fs::remove_file(&old);
            Ok(())
        }
        Err(e) => {
            let _ = fs::rename(&old, target);
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// 目标文件当前处于哪种状态。界面层据此决定显示什么、允许做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    /// 目标不存在
    Missing,
    /// 与备份逐字节一致 = 原版
    Original,
    /// 与备份不同 = 已汉化（或被人改过）
    Patched,
    /// 有目标、没有备份（可能从未汉化，也可能是备份被删了）
    NoBackup,
}

pub fn state_of(target: &Path) -> FileState {
    if !target.is_file() {
        return FileState::Missing;
    }
    let bak = backup_path(target);
    if !bak.is_file() {
        return FileState::NoBackup;
    }
    match (file_sha(target), file_sha(&bak)) {
        (Ok(a), Ok(b)) if a == b => FileState::Original,
        (Ok(_), Ok(_)) => FileState::Patched,
        _ => FileState::Missing,
    }
}

/// exe 里是否含有指定中文（按 UTF-16LE 找；Keil 的菜单/对话框资源就是这么存的）。
pub fn has_text(target: &Path, s: &str) -> bool {
    let Ok(bytes) = fs::read(target) else {
        return false;
    };
    let needle: Vec<u8> = s
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    bytes.windows(needle.len()).any(|w| w == needle.as_slice())
}

/// 粗略判断 exe 里是否已经含中文界面文字（用于"备份丢了但已经汉化过"的防呆）。
///
/// 只找资源层最典型的几个菜单词。Keil 的菜单资源是按 UTF-16 存的，
/// 字符串表那类老资源是 GBK 双字节，所以两种编码都要看。
pub fn looks_localized(target: &Path) -> bool {
    let Ok(bytes) = fs::read(target) else {
        return false;
    };
    let has = |n: &[u8]| bytes.windows(n.len()).any(|w| w == n);
    // 文件 / 工程 / 调试 / 帮助
    const GBK: [&[u8]; 4] = [
        b"\xCE\xC4\xBC\xFE",
        b"\xB9\xA4\xB3\xCC",
        b"\xB5\xF7\xCA\xD4",
        b"\xB0\xEF\xD6\xFA",
    ];
    const U16: [&[u8]; 4] = [
        b"\x87\x65\xF6\x4E",
        b"\xE5\x5D\x0B\x7A",
        b"\x03\x8C\xD5\x8B",
        b"\x2E\x5E\xA9\x52",
    ];
    let mut hit = 0;
    for i in 0..4 {
        if has(GBK[i]) || has(U16[i]) {
            hit += 1;
        }
    }
    hit >= 3
}

/// 判断一条"待翻译"文字其实是不是噪音：C51 内存模型/容量标记（`+/- 128K`）、
/// µVision 内部菜单资源名（`DbWinMenu`、`TemplateViewMenu`，用户永远看不到）。
fn noise(t: &str) -> bool {
    let t = t.trim();
    if t.is_empty() {
        return true;
    }
    // 纯数字 + 单位/范围符号
    if t.chars()
        .all(|c| c.is_ascii_digit() || "+-/. KMGkmgBb".contains(c))
    {
        return true;
    }
    // 驼峰内部标识符：无空格、全 ASCII 字母数字、含大写、够长
    let only_ident = t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    !t.contains(' ')
        && only_ident
        && t.chars().any(|c| c.is_ascii_uppercase())
        && t.len() > 8
}

pub fn build_plan(
    pe: &Pe,
    dict: &Dict,
    strict: bool,
    raw_scan: bool,
    no_menu: bool,
    only_str: bool,
    skip_offsets: &[usize],
) -> (Plan, res::Stats) {
    build_plan_ex(pe, dict, strict, raw_scan, no_menu, only_str, skip_offsets, true)
}

/// 只有 µVision 真正加载的那一份资源才值得改：中文系统上 Windows 的语言回落
/// 顺序是 zh-CN → zh → 中性 → en-US → 任意，所以永远是 0x0409（英文）那份。
/// 日语（0x0411）、英式英语（0x0809）等副本一律不碰，免得白改还有风险。
fn en_spans(pe: &Pe) -> Vec<(usize, usize)> {
    pe.leaves()
        .into_iter()
        .filter(|l| l.lang == 0x0409 || l.lang == 0)
        .map(|l| (l.off, l.off + l.size))
        .collect()
}

fn in_spans(spans: &[(usize, usize)], off: usize) -> bool {
    spans.iter().any(|&(a, b)| off >= a && off < b)
}

#[allow(clippy::too_many_arguments)]
pub fn build_plan_ex(
    pe: &Pe,
    dict: &Dict,
    strict: bool,
    raw_scan: bool,
    no_menu: bool,
    only_str: bool,
    skip_offsets: &[usize],
    repack: bool,
) -> (Plan, res::Stats) {
    let (mut strings, stats) = res::collect(pe, raw_scan);

    // second pass: reach the wide-string literals living in .rdata
    if !strict {
        let taken: std::collections::HashSet<usize> = strings.iter().map(|s| s.off).collect();
        let extra = res::scan_file(pe, &|t| dict.lookup(t).is_some());
        for e in extra {
            if !taken.contains(&e.off) {
                strings.push(e);
            }
        }
        strings.sort_by_key(|s| s.off);
        strings.dedup_by_key(|s| s.off);
    }

    let spans = en_spans(pe);
    let mut plan = Plan::default();
    let mut missing_count: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut skipped = 0usize;
    let skip_set: std::collections::HashSet<usize> = skip_offsets.iter().copied().collect();
    // 需要整块重排的块名（该块里至少有一条译文比原槽位长）
    let mut blocks_needing_repack: std::collections::HashSet<String> = Default::default();
    // 重排时被降级回原文的条目：从计划里摘掉，绝不能按老偏移单写
    let mut drop_mask: Vec<bool> = Vec::new();

    for s in strings {
        if skip_set.contains(&s.off) {
            skipped += 1;
            continue;
        }
        if only_str && s.kind != "string" {
            continue;
        }
        if no_menu && s.kind == "menu" {
            continue;
        }
        if s.kind == "string" && !in_spans(&spans, s.off) {
            // 语言不符的块默认一个字节都不碰；唯一例外是含 µ/μ 的 "µVision"：
            // 这个产品名在各语言块里写法完全一样，而 µ 在 GBK 下会显示成"礦"，
            // 标题栏正好取自这里，所以允许一并规范化成 uVision。
            let mu_fix = s.text.contains('\u{00B5}') || s.text.contains('\u{03BC}');
            if !mu_fix {
                plan.other_lang += 1;
                continue;
            }
        }
        let Some(cn) = dict.lookup(&s.text) else {
            // 兜底规则：µVision 里的 µ(U+00B5) 会被程序的 ANSI 通道压成单字节 0xB5，
            // GBK 又把 B5 56 读成一个字 → 标题栏显示"礦ision"。这里统一改成等长
            // 的 uVision（Keil 官方文档、可执行文件名本来也都写 uVision）。
            if s.text.contains('\u{00B5}') || s.text.contains('\u{03BC}') {
                let raw = s
                    .text
                    .replace("\u{00B5}Vision", "uVision")
                    .replace("\u{03BC}Vision", "uVision");
                if raw != s.text {
                    if let Ok(native) = gbk::native(s.kind, &s.block, &raw) {
                        if res::fits(&native, s.units) {
                            plan.hits.push(Hit {
                                off: s.off,
                                units: s.units,
                                original: s.text.clone(),
                                replacement: native,
                                alt: None,
                                kind: s.kind,
                                block: s.block.clone(),
                                prefix_off: match s.enc {
                                    Enc::LenPrefixed { prefix_off } => Some(prefix_off),
                                    Enc::ZeroTerm => None,
                                },
                                in_block: false,
                            });
                        }
                    }
                }
            }
            // only remember menu / dialog captions as translation candidates;
            // the string table is huge and full of internal format specs
            if s.kind != "string" && !noise(&s.text) {
                *missing_count.entry(s.text.clone()).or_insert(0) += 1;
            }
            continue;
        };
        // window class names must never be localized; a class name never carries an
        // accelerator '&', so that is our discriminator
        if !s.text.contains('&') && DANGER.contains(&dict::normalize(&s.text).as_str()) {
            plan.class_like += 1;
            continue;
        }
        if s.text.contains('%') || s.text.contains('|') || s.text.contains('\\')
            || s.text.contains('{') || s.text.contains('}') || s.text.trim().chars().count() < 2
        {
            plan.format_str += 1;
            continue;
        }
        // 优先"带加速键的完整译法"：放不下就先尝试整块重排（中文通常比英文短，
        // 重排后反而更省空间），实在不行才退化成丢加速键。
        let full_raw = dict::render(&s.text, cn);
        let plain_raw = dict::render_inner(&s.text, cn, false);
        if full_raw == s.text {
            plan.identical += 1;
            continue;
        }
        // RT_STRING 要换成"GBK 走私形态"，否则 µVision 的 CP1252 窄字符转换会把
        // 汉字压成 '?'（详见 gbk.rs）；menu/dialog 由 Windows 按 CP936 转换，用真汉字。
        let (full, plain) = match (gbk::native(s.kind, &s.block, &full_raw), gbk::native(s.kind, &s.block, &plain_raw)) {
            (Ok(f), Ok(p)) => (f, p),
            _ => {
                plan.smuggle_fail += 1;
                continue;
            }
        };
        // 带加速键的写法比不带的长，且"放不下"时它是可退让的
        let rendered_has_accel = full != plain && full.contains("(&");
        let plain_copy = plain.clone();
        let (rendered, dropped, want_block) = if res::fits(&full, s.units) {
            (full, false, false)
        } else if repack && s.kind == "string" {
            (full, false, true)
        } else if res::fits(&plain, s.units) {
            (plain, true, false)
        } else {
            plan.too_long += 1;
            continue;
        };
        if dropped {
            plan.accel_dropped += 1;
        }
        if rendered == s.text {
            plan.identical += 1;
            continue;
        }
        if !want_block && !res::fits(&rendered, s.units) {
            plan.too_long += 1;
            continue;
        }
        if want_block {
            blocks_needing_repack.insert(s.block.clone());
        }
        plan.hits.push(Hit {
            off: s.off,
            units: s.units,
            original: s.text.clone(),
            replacement: rendered,
            // 带加速键的写法放不下时，"去掉加速键"是最小退让：整块重排腾不出空间
            // 就先退到它（仍显示中文），实在不行才整条放弃
            alt: if !dropped && rendered_has_accel && res::fits(&plain_copy, s.units) {
                Some(plain_copy)
            } else {
                None
            },
            kind: s.kind,
            block: s.block.clone(),
            prefix_off: match s.enc {
                Enc::LenPrefixed { prefix_off } => Some(prefix_off),
                Enc::ZeroTerm => None,
            },
            in_block: false,
        });
    }

    let mut m: Vec<(String, usize)> = missing_count.into_iter().collect();
    m.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    plan.skipped = skipped;
    plan.missing = m.into_iter().take(2000).map(|(t, _)| t).collect();
    // 先做重名处理，再生成整块镜像：镜像内容必须与最终 plan.hits 一致
    dedup_names(&mut plan);

    // ---- 整块重排：把放不下的块重新打包成"总长不超原块"的镜像 ----
    drop_mask = vec![false; plan.hits.len()];
    if !blocks_needing_repack.is_empty() {
        let leaves = pe.leaves();
        let names: Vec<String> = {
            let mut v: Vec<String> = blocks_needing_repack.into_iter().collect();
            v.sort();
            v
        };
        for block in names {
            let Ok(id) = block.trim_start_matches("STRING ").parse::<u32>() else {
                continue;
            };
            let Some(leaf) = leaves.iter().find(|l| {
                l.typ == crate::pe::RT_STRING
                    && l.name == id.to_string()
                    && (l.lang == 0x0409 || l.lang == 0)
            }) else {
                continue;
            };
            let (boff, bsize) = (leaf.off, leaf.size);
            // 解析原块的 16 个槽位：[(数据起始, 单元数)]
            let mut slots: Vec<(usize, usize)> = Vec::new();
            let mut p = boff;
            for _ in 0..16 {
                if p + 2 > boff + bsize {
                    break;
                }
                let n = u16::from_le_bytes([pe.data[p], pe.data[p + 1]]) as usize;
                slots.push((p + 2, n));
                p += 2 + n * 2;
            }
            if slots.is_empty() || slots.iter().all(|&(_, n)| n == 0) {
                continue;
            }
            // 本块内所有命中都要参与重排，否则后面的串会错位
            let mut in_this_block: Vec<usize> = (0..plan.hits.len())
                .filter(|&i| plan.hits[i].block == block)
                .collect();
            if in_this_block.is_empty() {
                continue;
            }
            let mut map: std::collections::HashMap<usize, String> = Default::default();
            for &i in &in_this_block {
                map.insert(plan.hits[i].off, plan.hits[i].replacement.clone());
            }
            loop {
                let mut img: Vec<u8> = Vec::with_capacity(bsize);
                for &(doff, units) in &slots {
                    if let Some(t) = map.get(&doff) {
                        let u: Vec<u16> = t.encode_utf16().collect();
                        img.extend_from_slice(&(u.len() as u16).to_le_bytes());
                        for x in u {
                            img.extend_from_slice(&x.to_le_bytes());
                        }
                    } else {
                        img.extend_from_slice(&(units as u16).to_le_bytes());
                        if units > 0 {
                            img.extend_from_slice(&pe.data[doff..doff + units * 2]);
                        }
                    }
                }
                if img.len() <= bsize {
                    let mut padded = img;
                    padded.resize(bsize, 0);
                    plan.blocks.push(BlockEdit {
                        block: block.clone(),
                        off: boff,
                        size: bsize,
                        image: padded,
                    });
                    for &i in &in_this_block {
                        plan.hits[i].in_block = true;
                    }
                    break;
                }
                // 放不下：把本块里超出槽位最多的那条退化成原文，再试
                let mut victim: Option<usize> = None;
                let mut worst = 0usize;
                for &i in &in_this_block {
                    let h = &plan.hits[i];
                    let extra = h
                        .replacement
                        .encode_utf16()
                        .count()
                        .saturating_sub(h.units);
                    if extra > worst {
                        worst = extra;
                        victim = Some(i);
                    }
                }
                match victim {
                    Some(i) => {
                        // 先退到"不带加速键"的中文写法：中文照样显示，只是没了 Alt 键
                        if let Some(a) = plan.hits[i].alt.take() {
                            map.insert(plan.hits[i].off, a.clone());
                            plan.hits[i].replacement = a;
                            plan.accel_dropped += 1;
                            continue;
                        }
                        map.remove(&plan.hits[i].off);
                        in_this_block.retain(|&x| x != i);
                        // 才真正放弃：重排会把块内各串整体搬家，原偏移已经指向别人的位置。
                        // 这条如果还留在计划里，apply 就会按老偏移单写"原文"，
                        // 把重排好的块踩坏（实测 5 个菜单标题块各脏 15~237 字节）。
                        drop_mask[i] = true;
                    }
                    None => break,
                }
            }
        }
    }

    // 摘掉重排时被降级的条目（保持原文，不参与写入）
    if drop_mask.iter().any(|&d| d) {
        let mut it = drop_mask.iter();
        let before = plan.hits.len();
        plan.hits.retain(|_| !*it.next().unwrap_or(&false));
        plan.block_skipped += before - plan.hits.len();
    }

    (plan, stats)
}

/// 菜单/命令名的归一化键：去掉加速键后缀、省略号、空白与零宽字符，转小写。
fn name_key(s: &str) -> String {
    let mut t = s.trim().to_string();
    // 去掉尾部 "(&X)" 或 "(&X)..." 这种加速键写法
    for _ in 0..3 {
        if t.ends_with("...") {
            t.truncate(t.len() - 3);
            continue;
        }
        let n = t.len();
        if n >= 5 && t.ends_with(')') {
            if let Some(open) = t.rfind("(&") {
                if n - open <= 5 {
                    t.truncate(open);
                    continue;
                }
            }
        }
        break;
    }
    let mut out = String::with_capacity(t.len());
    for ch in t.chars() {
        if ch.is_whitespace() || ch == '\u{200b}' || ch == '\u{feff}' {
            continue;
        }
        out.push(ch);
    }
    out.to_lowercase()
}

/// 这个名字有没有可能被 µVision 当作菜单/命令名登记？
/// 菜单栏字符串都是短的、不带 `\t`、不带 `\n`（那是提示文本），
/// 对话框按钮/静态文本不参与菜单登记，所以不用管。
fn name_like(h: &Hit) -> bool {
    match h.kind {
        // 只有“会被 µVision 当名字登记”的三类需要唯一：
        // 菜单项、菜单栏标题块里的短串。对话框标题/对话框控件、普通字符串
        // 各自独立（同一个词出现在多个对话框里完全正常），不参与去重。
        "menu" => true,
        "string" => {
            title_block(&h.block)
                && !h.original.contains('\n')
                && !h.original.contains('\t')
                && h.original.chars().count() <= 40
        }
        _ => false,
    }
}

/// 顶层菜单栏标题所在的 STRING 块（实测 UV4 5.43：这 11 条标题就在这几个块的短串里）
fn title_block(block: &str) -> bool {
    matches!(
        block,
        "STRING 8"
            | "STRING 9"
            | "STRING 11"
            | "STRING 43"
            | "STRING 46"
            | "STRING 48"
            | "STRING 50"
    )
}

/// µVision 登记菜单名时走的是**窄字符**通道：非 ASCII 会被替成 '?'，
/// 于是"文件/编辑/视图"全都变成同一个键，报 `The top level menu '??' already exists`。
/// 实测把 ASCII 部分做出区分（`文件(&F)` vs `编辑(&E)`）就完全正常——
/// 这也是官方日语版 `ファイル(&F)` 能共存的原因。
/// **历史机制，已不再用于去重键**：曾用"只保留 ASCII"的方式给菜单名做键，
/// 因为真实汉字会全被压成 '?' 而撞键。现在改成 GBK 走私（见 gbk.rs），
/// 译文逐字节唯一，这个函数只剩诊断价值。
#[allow(dead_code)]
fn ascii_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii() && !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// µVision 按**名字**登记顶层菜单：两个不同资源翻成同一个名字 →
/// `The top level menu '??' already exists`。这里保证"译文名"全局唯一：
/// 先让菜单栏类资源（STRING 块里的短名字）优先，再按偏移顺序；重复的直接保留英文。
fn dedup_names(plan: &mut Plan) {
    if plan.hits.is_empty() {
        return;
    }
    let mut order: Vec<usize> = (0..plan.hits.len()).collect();
    order.sort_by_key(|&i| {
        let h = &plan.hits[i];
        let prio = match h.kind {
            "string" => 0usize,
            "menu" => 1,
            _ => 2,
        };
        (prio, h.off)
    });
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut keep = vec![true; plan.hits.len()];
    for i in order {
        // 菜单项（含右键上下文菜单）允许重复：µVision 只有在**顶层菜单栏标题**
        // 重名时才报 `The top level menu '…' already exists`，而标题来自 STRING
        // 块（见 title_block）。对菜单项做唯一化只会让重复出现的条目整条退回英文，
        // 表现就是"右键菜单还夹着英文"。
        if plan.hits[i].kind == "menu" {
            continue;
        }
        if !name_like(&plan.hits[i]) {
            continue;
        }
        let is_title = title_block(&plan.hits[i].block);
        // 走私形态下译文是逐字节唯一的 GBK 字节串，直接用整串做键即可；
        // 只剩"两处真的译成同一个词"才会撞——那种情况必须留一条英文，
        // 否则 µVision 会报 `The top level menu '…' already exists` 直接退出。
        let (bucket, k) = if is_title {
            ("A".to_string(), plan.hits[i].replacement.clone())
        } else {
            ("N".to_string(), name_key(&plan.hits[i].replacement))
        };
        if !used.insert(format!("{}:{}", bucket, k)) {
            keep[i] = false;
            plan.dup_skipped += 1;
        }
    }
    let mut it = keep.iter();
    plan.hits.retain(|_| *it.next().unwrap_or(&true));
}

/// 计划里所有“会被改写的字节区间”：字符串槽位 + 整块重排块
fn plan_ranges(plan: &Plan) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = Vec::with_capacity(plan.hits.len() + plan.blocks.len());
    for h in &plan.hits {
        if h.in_block {
            continue;
        }
        v.push((h.off, h.off + h.units * 2));
    }
    for b in &plan.blocks {
        v.push((b.off, b.off + b.size));
    }
    v.sort();
    v
}

fn overlaps_any(ranges: &[(usize, usize)], r: (usize, usize)) -> bool {
    ranges.iter().any(|x| r.0 < x.1 && x.0 < r.1)
}

/// 把一条译文写进原槽位，总字节数不变。
///
/// 关键细节（踩过的坑，决定能不能正常启动）：
/// - `RT_STRING` 是**打包**的：`[WORD 长度][字符…]` 连续排布，长度前缀就是下一段的起址。
///   一旦把前缀改小，下一段就从填充区里读长度（读到 0）→ 后面整片字符串全变空 →
///   µVision 建菜单时拿到空菜单名 → `The top level menu '' already exists`。
///   所以**前缀一个字节都不动**，用 NUL 填充：`LoadStringW` 读到第一个 NUL 就截断，字符串照样正确。
/// - `RT_MENU` / `RT_DIALOG` 里的字符串是 NUL 结尾、后面紧跟 DWORD 对齐的下一个结构。
///   这里**必须用空格填充**：填 NUL 会让解析器提前认为字符串结束，接着把填充里的 0 当成
///   "菜单结束"，菜单项被截断。空格不结束字符串，长度与对齐保持原样。
/// - `.rdata` 里的宽字符串字面量是独立 C 串，用 NUL 填充最干净。
fn write_str(buf: &mut [u8], hit: &Hit) -> io::Result<()> {
    let units: Vec<u16> = hit.replacement.encode_utf16().collect();
    if units.len() > hit.units {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "replacement longer than the original slot",
        ));
    }
    // 结构类资源（菜单/对话框）不能出现提前的 NUL，用空格撑满剩余槽位
    let pad: u16 = match hit.kind {
        "menu" | "dialog-item" | "dialog-title" => 0x0020,
        _ => 0x0000,
    };
    let mut p = hit.off;
    for u in &units {
        let b = u.to_le_bytes();
        buf[p] = b[0];
        buf[p + 1] = b[1];
        p += 2;
    }
    while p < hit.off + hit.units * 2 {
        let b = pad.to_le_bytes();
        buf[p] = b[0];
        buf[p + 1] = b[1];
        p += 2;
    }
    // 故意不改 prefix_off：理由见函数注释
    Ok(())
}

pub enum ApplyOutcome {
    Patched { hits: usize, bytes: usize },
    Refused(String),
}


/// 产品名里的 µ(U+00B5)/μ(U+03BC) 在 ANSI 通道会被压成单字节 0xB5，再按 GBK 解释就变成
/// “礦”。这里把它等长改写成 u（µVision → uVision），字节数完全不变，只影响产品名显示。
fn mu_fix(buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i + 14 <= buf.len() {
        let is_mu = (buf[i] == 0xB5 && buf[i + 1] == 0) || (buf[i] == 0xBC && buf[i + 1] == 0x03);
        if is_mu
            && &buf[i + 2..i + 14] == b"V\x00i\x00s\x00i\x00o\x00n\x00".as_ref()
        {
            buf[i] = b'u';
            buf[i + 1] = 0;
            n += 1;
            i += 14;
        } else {
            i += 1;
        }
    }
    n
}

pub fn apply(
    target: &Path,
    dict: &Dict,
    dry_run: bool,
    force: bool,
    strict: bool,
    raw_scan: bool,
    no_menu: bool,
    only_str: bool,
    only_offsets: &[usize],
    skip_offsets: &[usize],
) -> io::Result<(ApplyOutcome, Plan, res::Stats)> {
    let cur = fs::read(target)?;
    let bak = backup_path(target);
    let bak_sha_file = backup_sha_path(target);
    let cur_sha = sha256::hex_of(&cur);

    // 决定"拿哪份字节当打补丁的基准"：
    //  - 一般就是当前 exe；
    //  - 已经汉化过（当前与备份不同、但里面已经是中文）时，必须以**原版备份**为基准，
    //    否则英文早被换掉了，新字典一条也命中不了 —— 表现为"重新汉化没反应"。
    let mut base = cur.clone();
    let mut conflict = false;
    if bak.exists() {
        let bak_data = fs::read(&bak)?;
        let bak_sha = sha256::hex_of(&bak_data);
        if bak_sha != cur_sha {
            if looks_localized(target) {
                base = bak_data;
            } else if !force {
                conflict = true;
            }
        }
    }

    // 产品名 µ→u 在“读入后立刻”归一到源数据里，后面所有解析/计划/写盘都基于同一份字节，
    // 这样 apply 与 verify 的口径完全一致（等长改写，不改变任何偏移）。
    let mut fixed = base.clone();
    let mu_n = mu_fix(&mut fixed);
    let _ = mu_n;
    let pe = Pe::from_bytes(fixed.clone())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let (mut plan, stats) = build_plan(&pe, dict, strict, raw_scan, no_menu, only_str, skip_offsets);
    if !only_offsets.is_empty() {
        plan.hits.retain(|h| only_offsets.contains(&h.off));
    }

    if conflict {
        return Ok((
            ApplyOutcome::Refused(format!(
                "目标文件与备份不一致，而且看不出是汉化版（可能被 Keil 升级或第三方工具改过）。\n  当前 : {}\n  备份 : {}\n如确认以当前版本为新的“原版”，加 --force 重新建立备份。",
                cur_sha,
                sha256::hex_of(&fs::read(&bak)?)
            )),
            plan,
            stats,
        ));
    }

    if dry_run {
        return Ok((
            ApplyOutcome::Patched {
                hits: plan.hits.len(),
                bytes: 0,
            },
            plan,
            stats,
        ));
    }

    // (re)create the pristine backup
    let need_backup = match fs::read(&bak) {
        Ok(b) => b != base,
        Err(_) => true,
    };
    if need_backup {
        fs::write(&bak, &base)?;
        let mut f = fs::File::create(&bak_sha_file)?;
        writeln!(f, "{}", sha256::hex_of(&base))?;
    }

    let mut buf = fixed;
    let mut applied = 0usize;
    // 整块重排的块必须先写：它会把块内所有串（含没翻译的）重新排一遍
    for b in &plan.blocks {
        let end = b.off + b.size;
        if end > buf.len() || b.image.len() != b.size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "block image out of range",
            ));
        }
        buf[b.off..end].copy_from_slice(&b.image);
    }
    for hit in &plan.hits {
        if hit.in_block {
            continue;
        }
        write_str(&mut buf, hit)?;
        applied += 1;
    }
    applied += plan.hits.iter().filter(|h| h.in_block).count();

    // .rdata / 资源里的窄字节·宽字符界面字面量（窗口标题、停靠窗格名等），白名单逐条改。
    // 与资源槽位重叠的位置一律跳过：那些字节已经由资源层写过，再写一次会互相盖坏。
    let lit_guard = plan_ranges(&plan);
    let mut lit_hits = crate::lit::plan(&pe);
    lit_hits.retain(|h| !overlaps_any(&lit_guard, (h.off, h.off + h.slot)));
    let mut lit_done = 0usize;
    for h in &lit_hits {
        if crate::lit::write_one(&mut buf, h) {
            lit_done += 1;
        }
    }
    let _ = lit_done;

    // 先就地写；写不进去（µVision 正开着，映像被映射）就走"改名让位"的热替换
    match fs::OpenOptions::new().write(true).open(target) {
        Ok(mut f) => {
            f.write_all(&buf)?;
            f.flush()?;
        }
        Err(_) => {
            if let Err(e) = write_replacing(target, &buf) {
                return Ok((
                    ApplyOutcome::Refused(format!(
                        "无法写入 {}：{}\n请以管理员身份运行本工具，或先关闭 µVision 再试。",
                        target.display(),
                        e
                    )),
                    plan,
                    stats,
                ));
            }
        }
    }

    Ok((
        ApplyOutcome::Patched {
            hits: applied,
            bytes: buf.len(),
        },
        plan,
        stats,
    ))
}

pub fn revert(target: &Path) -> io::Result<String> {
    let bak = backup_path(target);
    let bak_sha_file = backup_sha_path(target);
    if !bak.exists() {
        return Ok("没有找到备份文件，无需还原（或者这个 exe 从未被汉化过）。".into());
    }
    let data = fs::read(&bak)?;
    let got = sha256::hex_of(&data);
    if let Ok(rec) = fs::read_to_string(&bak_sha_file) {
        let rec = rec.trim();
        if !rec.is_empty() && rec != got {
            return Ok(format!(
                "备份文件校验失败（记录 {}，实际 {}），已中止还原以免写坏文件。",
                rec,
                got
            ));
        }
    }
    match fs::OpenOptions::new().write(true).open(target) {
        Ok(mut f) => {
            f.write_all(&data)?;
            f.flush()?;
            Ok(format!(
                "已还原为原版（{} 字节，sha256 {}）。备份仍保留，可再次汉化。",
                data.len(),
                got
            ))
        }
        Err(_) => match write_replacing(target, &data) {
            Ok(()) => Ok(format!(
                "已还原为原版（{} 字节，sha256 {}）。µVision 正在运行，重开它才会变回英文。",
                data.len(),
                got
            )),
            Err(e) => Ok(format!(
                "无法写入 {}：{}\n请以管理员身份运行本工具，或先关闭 µVision 再试。",
                target.display(),
                e
            )),
        },
    }
}

/// 逐字节比对"已汉化的文件"与"原版备份"，用证据回答"到底有没有动到代码"。
///
/// 判定标准：
/// 1. 文件长度必须与原版相同（PE 结构、节表、资源目录偏移全部不变）；
/// 2. 每一个不同的字节都必须落在某个**字符串槽位**内，或者落在 RT_STRING 的
///    长度前缀 WORD 上（译文变短时必须改写它）；
/// 3. 每个槽位里的新内容必须能被 UTF-16 正确解码，且等于计划里的中文（或保持原文）。
pub fn verify(
    target: &Path,
    dict: &Dict,
    strict: bool,
    raw_scan: bool,
    no_menu: bool,
    only_str: bool,
) -> io::Result<(bool, String)> {
    use crate::out::{pad, pad_left};
    let bak = backup_path(target);
    if !bak.exists() {
        return Ok((
            false,
            format!(
                "{} 还没有备份：说明这个文件从未被本工具改过（或备份已被删除）。\n",
                target.display()
            ),
        ));
    }
    let mut cur = fs::read(target)?;
    let mut orig = fs::read(&bak)?;
    let mu_n = mu_fix(&mut cur);
    mu_fix(&mut orig);
    let mut s = String::new();
    s.push_str(&format!(
        "{}: {}\n{}: {}\n",
        pad("比对对象", 10),
        target.display(),
        pad("对照原版", 10),
        bak.display()
    ));

    if cur.len() != orig.len() {
        s.push_str(&format!(
            "{}: {} / {} 字节  ✗ 长度不同，文件结构已被改变\n",
            pad("文件长度", 10),
            cur.len(),
            orig.len()
        ));
        s.push_str("\n结论：✗ 不通过（长度变了就不是等长覆盖，必须 revert 后重来）\n");
        return Ok((false, s));
    }
    s.push_str(&format!(
        "{}: {} 字节（原版 {} 字节，等长 ✓）\n",
        pad("文件长度", 10),
        cur.len(),
        orig.len()
    ));

    let pe = Pe::from_bytes(orig.clone())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let (plan, _) = build_plan(&pe, dict, strict, raw_scan, no_menu, only_str, &[]);

    // 允许改动的区间：字符串槽位 + RT_STRING 长度前缀 + 整块重排块
    let mut ranges: Vec<(usize, usize, u8)> = Vec::with_capacity(plan.hits.len() * 2 + plan.blocks.len());
    for h in &plan.hits {
        if h.in_block {
            continue;
        }
        ranges.push((h.off, h.off + h.units * 2, 0)); // 0 = 槽位
        if let Some(p) = h.prefix_off {
            ranges.push((p, p + 2, 1)); // 1 = 长度前缀
        }
    }
    for b in &plan.blocks {
        ranges.push((b.off, b.off + b.size, 2)); // 2 = 整块重排块
    }
    let lit_guard = plan_ranges(&plan);
    let mut lit_hits = crate::lit::plan(&pe);
    lit_hits.retain(|h| !overlaps_any(&lit_guard, (h.off, h.off + h.slot)));
    for h in &lit_hits {
        ranges.push((h.off, h.off + h.slot, 3)); // 3 = 字面量白名单命中的字节
    }
    // 整块镜像必须逐字节一致
    let mut block_bad: Vec<String> = Vec::new();
    let mut block_diff_bytes = 0usize;
    for b in &plan.blocks {
        let end = b.off + b.size;
        if end > cur.len() || b.image.len() != b.size {
            block_bad.push(format!("{} 越界", b.block));
            continue;
        }
        let got = &cur[b.off..end];
        // 字面量白名单（例如宽串 "µVision"→"uVision"）可能落在资源块里，
        // 这些位置由字面量层负责，块镜像核对时跳过，避免重复记账。
        let diff = got
            .iter()
            .zip(b.image.iter())
            .enumerate()
            .filter(|(i, (a, c))| {
                if a == c {
                    return false;
                }
                let abs = b.off + i;
                !lit_hits.iter().any(|h| abs >= h.off && abs < h.off + h.slot)
            })
            .count();
        block_diff_bytes += diff;
        if diff != 0 {
            block_bad.push(format!(
                "{} @0x{:X} 有 {} 字节与计划镜像不一致",
                b.block, b.off, diff
            ));
        }
    }
    ranges.sort();
    let starts: Vec<usize> = ranges.iter().map(|r| r.0).collect();
    let which_range = |i: usize| -> Option<u8> {
        let k = match starts.binary_search(&i) {
            Ok(k) => k,
            Err(0) => return None,
            Err(k) => k - 1,
        };
        let (a, b, kind) = ranges[k];
        if i >= a && i < b {
            Some(kind)
        } else {
            None
        }
    };

    let (mut diff_slot, mut diff_prefix, mut diff_outside, mut diff_lit) =
        (0usize, 0usize, 0usize, 0usize);
    let mut outside_at: Vec<usize> = Vec::new();
    for i in 0..cur.len() {
        if cur[i] == orig[i] {
            continue;
        }
        match which_range(i) {
            Some(0) => diff_slot += 1,
            Some(1) => diff_prefix += 1,
            Some(3) => diff_lit += 1,
            Some(_) => diff_slot += 1, // 整块重排块内部：已在上面逐字节核对
            None => {
                diff_outside += 1;
                if outside_at.len() < 20 {
                    outside_at.push(i);
                }
            }
        }
    }

    // 槽位内容核对
    let mut ok_slot = 0usize;
    let mut kept = 0usize;
    let mut bad_slot: Vec<(usize, String, String)> = Vec::new();
    let mut bad_utf16 = 0usize;
    for h in &plan.hits {
        if h.in_block {
            if block_bad.is_empty() {
                ok_slot += 1;
            }
            continue;
        }
        let end = h.off + h.units * 2;
        let mut units: Vec<u16> = cur[h.off..end]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        let text = match String::from_utf16(&units) {
            Ok(t) => t,
            Err(_) => {
                bad_utf16 += 1;
                continue;
            }
        };
        // 结构类资源（菜单/对话框）用空格撑满槽位，比较时把尾部 NUL/空格都去掉
        fn trim_pad(s: &str) -> &str {
            s.trim_end_matches(['\0', ' '])
        }
        // 字面量层会把宽串里的 µVision 统一成 uVision，比较前先做同样的归一化
        fn norm_lit(s: &str) -> String {
            s.replace("µVision", "uVision")
        }
        if trim_pad(&norm_lit(&text)) == trim_pad(&norm_lit(&h.replacement)) {
            ok_slot += 1;
        } else if trim_pad(&norm_lit(&text)) == trim_pad(&norm_lit(&h.original)) {
            kept += 1; // 计划里有、实际没改（被排除清单/筛选跳过），属于正常
        } else if bad_slot.len() < 10 {
            bad_slot.push((h.off, h.original.clone(), text));
        }
    }

    let ok = diff_outside == 0 && bad_slot.is_empty() && bad_utf16 == 0 && block_bad.is_empty();
    s.push_str(&format!(
        "{}: {} 字节（原版 {} 字节）  {}\n",
        pad("结构核对", 10),
        cur.len(),
        orig.len(),
        if ok { "✓ 等长，PE 头 / 节表 / 资源目录全部未变" } else { "✗" }
    ));
    s.push_str(&format!(
        "{}: {}\n",
        pad("计划替换", 10),
        plan.hits.len()
    ));
    s.push_str(&format!(
        "{}: {}\n  ├─ 字符串槽位内 {} 字节  ✓\n  ├─ 字符串长度前缀 {} 字节  ✓（译文变短时必需）\n  ├─ .rdata 字面量 {} 字节（{} 条白名单）\n  └─ 槽位以外 {} 字节  {}\n",
        pad("改动字节", 10),
        diff_slot + diff_prefix + diff_outside + diff_lit,
        diff_slot,
        diff_prefix,
        diff_lit,
        lit_hits.len(),
        diff_outside,
        if diff_outside == 0 { "✓ 代码段 / 资源结构零改动" } else { "✗ 有改动落在槽位外" }
    ));
    if !outside_at.is_empty() {
        let list: Vec<String> = outside_at.iter().map(|o| format!("0x{:X}", o)).collect();
        s.push_str(&format!("    越界偏移（前 20）：{}\n", list.join(" ")));
    }
    s.push_str(&format!(
        "{}: {} 处已替换  ✓ / {} 处保持原文（被排除清单或筛选跳过） / {} 处 UTF-16 非法\n",
        pad("槽位核对", 10),
        ok_slot,
        kept,
        bad_utf16
    ));
    if !plan.blocks.is_empty() {
        s.push_str(&format!(
            "{}: {} 个 RT_STRING 块整块重排，块内差异 {} 字节  {}\n",
            pad("整块重排", 10),
            plan.blocks.len(),
            block_diff_bytes,
            if block_bad.is_empty() {
                "✓ 与计划镜像逐字节一致（块长未变，只是块内串重新排布）"
            } else {
                "✗ 与计划镜像不符"
            }
        ));
        for b in &block_bad {
            s.push_str(&format!("    {}\n", b));
        }
    }
    if !bad_slot.is_empty() {
        s.push_str("  与计划不一致的槽位（前 10）：\n");
        for (off, want, got) in &bad_slot {
            s.push_str(&format!(
                "    0x{:X}  应为 {:?}  实际 {:?}\n",
                off, want, got
            ));
        }
    }
    s.push_str(&format!(
        "\n{}：{}\n",
        pad("结论", 10),
        if ok {
            "✓ 只替换了界面字符串，代码、资源结构、文件长度均未改动，原有功能不受影响"
        } else {
            "✗ 不通过，请 revert 还原后重新排查"
        }
    ));
    // 让对齐的表格不因中文标签宽度差异而错位：pad 已按显示宽度处理
    let _ = pad_left;
    Ok((ok, s))
}

pub fn status(target: &Path) -> io::Result<String> {
    if !target.exists() {
        return Ok(format!("找不到目标文件：{}\n", target.display()));
    }
    let cur = file_sha(target)?;
    let meta = fs::metadata(target)?;
    let bak = backup_path(target);
    let lw = 12; // 中文标签按显示宽度对齐
    let mut s = String::new();
    s.push_str(&format!(
        "{}: {}\n",
        crate::out::pad("目标", lw),
        target.display()
    ));
    s.push_str(&format!(
        "{}: {} 字节（{:.2} MB）\n",
        crate::out::pad("文件大小", lw),
        meta.len(),
        meta.len() as f64 / 1048576.0
    ));
    s.push_str(&format!(
        "{}: {}\n",
        crate::out::pad("当前 sha256", lw),
        cur
    ));
    if bak.exists() {
        let bs = file_sha(&bak)?;
        s.push_str(&format!(
            "{}: {}\n{}: {}\n",
            crate::out::pad("备份文件", lw),
            bak.display(),
            crate::out::pad("备份 sha256", lw),
            bs
        ));
        if bs == cur {
            s.push_str(&format!(
                "{}: 原版（未汉化 / 已还原，与备份逐字节一致）\n",
                crate::out::pad("当前状态", lw)
            ));
        } else {
            s.push_str(&format!(
                "{}: 已汉化（可 revert 还原为上面这个原版）\n",
                crate::out::pad("当前状态", lw)
            ));
        }
    } else {
        s.push_str(&format!(
            "{}: 尚未创建\n{}: 未汉化（首次 apply 会自动备份原版）\n",
            crate::out::pad("备份文件", lw),
            crate::out::pad("当前状态", lw)
        ));
    }
    Ok(s)
}

pub fn list_strings(pe: &Pe, dict: &Dict, filter: Option<&str>, limit: usize) -> String {
    use crate::out::{pad, pad_left};
    // 原文和译文里的换行/制表符会把表格打散，统一转成可见转义
    fn esc(s: &str) -> String {
        s.replace('\n', "\\n").replace('\r', "\\r")
    }
    let (strings, _) = res::collect(pe, false);
    let f = filter.map(|s| s.to_lowercase());
    let mut out = String::new();
    let mut n = 0;
    let mut hit = 0usize;
    out.push_str(&format!(
        "{}  {}  {}  {}  {}\n",
        pad_left("偏移", 10),
        pad_left("字长", 4),
        pad("类型", 12),
        pad("英文原文", 40),
        "中文译文"
    ));
    for s in &strings {
        if let Some(f) = &f {
            if !s.text.to_lowercase().contains(f.as_str()) {
                continue;
            }
        }
        let cn = match dict.lookup(&s.text) {
            Some(c) => {
                hit += 1;
                // 显示"真正会写进 exe 的样子"（含加速键、省略号），放不下要标出来
                match dict::render_fit(&s.text, c, s.units) {
                    Some((r, true)) => format!("{}  ←槽位不够，去掉加速键", esc(&r)),
                    Some((r, false)) => esc(&r),
                    None => format!("{}  ←超长，会跳过", esc(&dict::render(&s.text, c))),
                }
            }
            None => "—".to_string(),
        };
        out.push_str(&format!(
            "{}  {}  {}  {}  {}\n",
            pad_left(&format!("0x{:X}", s.off), 10),
            pad_left(&s.units.to_string(), 4),
            pad(&s.kind, 12),
            pad(&esc(&s.text), 40),
            cn
        ));
        n += 1;
        if n >= limit {
            out.push_str(&format!(
                "…（已截断，共 {} 条；用 --limit 调大或 --filter 过滤）\n",
                strings.len()
            ));
            break;
        }
    }
    out.push_str(&format!(
        "\n可翻译字符串共 {} 条，字典已覆盖 {} 条（其余显示为 —）\n",
        strings.len(),
        hit
    ));
    out
}

pub fn export_tsv(pe: &Pe, out_path: &Path, dict: &Dict) -> io::Result<usize> {
    let (strings, _) = res::collect(pe, false);
    let mut seen = std::collections::HashSet::new();
    let mut text = String::new();
    text.push_str("# keil-cn 翻译模板：左侧英文原文，右侧填中文，保存后用 --dict 指定\n");
    for s in &strings {
        let key = dict::normalize(&s.text);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        let cn = dict.lookup(&s.text).cloned().unwrap_or_default();
        text.push_str(&format!("{}\t{}\n", s.text, cn));
    }
    // 带 UTF-8 BOM 写出：直接用 Excel / 记事本打开中文都不会乱码
    let mut bytes = vec![0xEFu8, 0xBB, 0xBF];
    bytes.extend_from_slice(text.as_bytes());
    fs::write(out_path, &bytes)?;
    Ok(text.lines().count().saturating_sub(1))
}

/// which dictionary entries actually hit something in this exe?
pub fn check_dict(pe: &Pe, dict: &Dict) -> (usize, Vec<String>) {
    let (strings, _) = res::collect(pe, false);
    let mut present: std::collections::HashSet<String> = std::collections::HashSet::new();
    for s in &strings {
        present.insert(dict::normalize(&s.text));
    }
    let mut hit = 0usize;
    let mut miss: Vec<String> = Vec::new();
    for (k, _v) in dict.entries() {
        if present.contains(k) {
            hit += 1;
        } else {
            miss.push(k.clone());
        }
    }
    miss.sort();
    (hit, miss)
}



