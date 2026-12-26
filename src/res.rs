//! Extract every *translatable* string from VERSIONINFO-free UI resources:
//! RT_MENU (menu templates), RT_DIALOG (dialog templates), RT_STRING (string table).
//!
//! Safety rule: a resource block is only used when it parses completely and passes
//! structural validation. Anything suspicious is dropped, so we never rewrite bytes
//! that are not a human-readable caption (control class names, font names, blobs...).

use crate::pe::{decode_utf16, read_utf16z, utf16_len, Leaf, Pe, RT_DIALOG, RT_MENU, RT_STRING};

#[derive(Clone, Debug)]
pub enum Enc {
    /// NUL-terminated UTF-16; capacity == original unit count (we never grow a string)
    ZeroTerm,
    /// WORD length prefix + units; the prefix must be rewritten when the text shrinks
    LenPrefixed { prefix_off: usize },
}

#[derive(Clone, Debug)]
pub struct UiStr {
    pub off: usize,
    /// original length in UTF-16 units (this is also the hard capacity)
    pub units: usize,
    pub enc: Enc,
    pub text: String,
    pub block: String,
    pub kind: &'static str,
}

#[derive(Default, Debug)]
pub struct Stats {
    pub menu_ok: usize,
    pub menu_bad: usize,
    pub dlg_ok: usize,
    pub dlg_bad: usize,
    pub dlg_scan: usize,
    pub str_ok: usize,
    pub str_bad: usize,
}

struct Cur<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn new(d: &'a [u8], p: usize) -> Self {
        Cur { d, p }
    }
    fn u16(&mut self) -> Option<u16> {
        let v = crate::pe::rd_u16(self.d, self.p)?;
        self.p += 2;
        Some(v)
    }
    fn u32(&mut self) -> Option<u32> {
        let v = crate::pe::rd_u32(self.d, self.p)?;
        self.p += 4;
        Some(v)
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.p = self.p.checked_add(n)?;
        if self.p <= self.d.len() {
            Some(())
        } else {
            None
        }
    }
    /// align: 0=不对齐, 1=按块内相对偏移做 DWORD 对齐, 2=按文件绝对偏移做 DWORD 对齐
    fn align_n(&mut self, mode: u8, base: usize) -> Option<()> {
        let off = match mode {
            1 => self.p.checked_sub(base)?,
            2 => self.p,
            _ => return Some(()),
        };
        let pad = (4 - (off % 4)) % 4;
        if pad > 0 {
            self.skip(pad)?;
        }
        Some(())
    }
    /// ordinal-or-string (dialog templates)
    fn name(&mut self) -> Option<(String, Option<(usize, usize)>)> {
        let v = crate::pe::rd_u16(self.d, self.p)?;
        if v == 0xFFFF {
            let idx = crate::pe::rd_u16(self.d, self.p + 2)?;
            self.p += 4;
            return Some((format!("#{}", idx), None));
        }
        let start = self.p;
        let (s, units, next) = read_utf16z(self.d, self.p, 4096)?;
        self.p = next;
        Some((s, Some((start, units))))
    }
    /// WORD length-prefixed UTF-16 (classic MENU templates)
    /// returns (text, units, text_offset)
    fn wstr(&mut self) -> Option<(String, usize, usize)> {
        let len = crate::pe::rd_u16(self.d, self.p)? as usize;
        let start = self.p + 2;
        let bytes = len.checked_mul(2)?;
        if start.checked_add(bytes)? > self.d.len() {
            return None;
        }
        let s = decode_utf16(&self.d[start..start + bytes]);
        self.p = start + bytes;
        Some((s, len, start))
    }
    /// NUL-terminated string only
    fn z(&mut self) -> Option<(String, usize, usize)> {
        let (s, units, next) = read_utf16z(self.d, self.p, 4096)?;
        self.p = next;
        Some((s, units, next))
    }
}

pub fn collect(pe: &Pe, raw_scan: bool) -> (Vec<UiStr>, Stats) {
    let mut out = Vec::new();
    let mut st = Stats::default();

    for leaf in pe.leaves() {
        match leaf.typ {
            RT_MENU => {
                // µVision ships MFC-style menu templates whose item layout does not
                // match plain MENU/MENUEX in every block, so a structured parse can
                // both drop items and mis-locate offsets. Sweep the block instead:
                // every caption is a NUL-terminated run of printable UI characters.
                st.menu_ok += 1;
                out.append(&mut scan_menu(pe, &leaf));
            },
            RT_DIALOG => match parse_dialog(pe, &leaf) {
                Some(mut v) => {
                    st.dlg_ok += 1;
                    out.append(&mut v);
                }
                None => {
                    st.dlg_bad += 1;
                    if std::env::var_os("KEILCN_DEBUG").is_some() {
                        let hi = (leaf.off + 40).min(pe.data.len());
                        let hex: String = pe.data[leaf.off..hi]
                            .iter()
                            .map(|b| format!("{:02X} ", b))
                            .collect();
                        eprintln!("DLG-BAD name={} size={} off={:#x} | {}", leaf.name, leaf.size, leaf.off, hex);
                    }
                    // A block that does not parse as a standard template may hold a
                    // program-specific structure (µVision keeps menu definitions in
                    // dialog-shaped blobs). Blind scanning such a block proved able to
                    // break menu construction, so it is opt-in (--raw-scan) only.
                    if raw_scan {
                        let mut v = scan_block(pe, &leaf, "dialog-scan");
                        st.dlg_scan += if v.is_empty() { 0 } else { 1 };
                        out.append(&mut v);
                    }
                }
            },
            RT_STRING => match parse_strtab(pe, &leaf) {
                Some(mut v) => {
                    st.str_ok += 1;
                    out.append(&mut v);
                }
                None => st.str_bad += 1,
            },
            _ => {}
        }
    }

    out.sort_by_key(|s| s.off);
    out.dedup_by_key(|s| s.off);
    (out, st)
}

// ---------------------------------------------------------------- menu templates

fn parse_menu(pe: &Pe, leaf: &Leaf) -> Option<Vec<UiStr>> {
    let d = &pe.data;
    let end = leaf.off.checked_add(leaf.size)?;
    if end > d.len() {
        return None;
    }
    let ver = crate::pe::rd_u16(d, leaf.off)?;
    let hdr = crate::pe::rd_u16(d, leaf.off + 2)? as usize;
    let body = leaf.off + if hdr >= 4 { hdr } else { 4 };

    let mut cur = Cur::new(&d[..end], body);
    let mut res = Vec::new();
    let block = format!("MENU {}", leaf.name);

    let ok = if ver == 0 {
        menu_classic(&mut cur, &block, 0, &mut res)
    } else {
        menu_ex(&mut cur, &block, 0, &mut res)
    };
    if ok && !res.is_empty() {
        Some(res)
    } else {
        None
    }
}

fn push_menu_str(res: &mut Vec<UiStr>, block: &str, next: usize, text: String, units: usize) {
    if text.trim().is_empty() || units == 0 {
        return;
    }
    res.push(UiStr {
        off: next - (units + 1) * 2,
        units,
        enc: Enc::ZeroTerm,
        text,
        block: block.to_string(),
        kind: "menu",
    });
}

/// classic MENU items carry a WORD length prefix instead of a NUL terminator.
fn push_menu_wstr(res: &mut Vec<UiStr>, block: &str, text_off: usize, text: String, units: usize) {
    if text.trim().is_empty() || units == 0 {
        return;
    }
    res.push(UiStr {
        off: text_off,
        units,
        enc: Enc::LenPrefixed { prefix_off: text_off - 2 },
        text,
        block: block.to_string(),
        kind: "menu",
    });
}

fn menu_classic(cur: &mut Cur, block: &str, depth: usize, res: &mut Vec<UiStr>) -> bool {
    if depth > 8 {
        return false;
    }
    loop {
        let flags = match cur.u16() {
            Some(v) => v,
            None => return false,
        };
        if flags == 0 {
            return true;
        }
        if flags & 0x10 != 0 {
            // popup: no menu id, the caption follows immediately
            let (text, units, at) = match cur.wstr() {
                Some(v) => v,
                None => return false,
            };
            push_menu_wstr(res, block, at, text, units);
            if !menu_classic(cur, block, depth + 1, res) {
                return false;
            }
        } else {
            if cur.u16().is_none() {
                return false;
            }
            let (text, units, at) = match cur.wstr() {
                Some(v) => v,
                None => return false,
            };
            push_menu_wstr(res, block, at, text, units);
        }
    }
}

fn menu_ex(cur: &mut Cur, block: &str, depth: usize, res: &mut Vec<UiStr>) -> bool {
    if depth > 8 {
        return false;
    }
    loop {
        let ty = match cur.u32() {
            Some(v) => v,
            None => return false,
        };
        if ty == 0 {
            return true;
        }
        if cur.u32().is_none() || cur.u32().is_none() || cur.u16().is_none() {
            return false;
        }
        let (text, units, next) = match cur.z() {
            Some(v) => v,
            None => return false,
        };
        push_menu_str(res, block, next, text, units);
        if ty & 0x01 != 0 && !menu_ex(cur, block, depth + 1, res) {
            return false;
        }
    }
}

// ------------------------------------------------------------- dialog templates

const CLASSES: &[&str] = &[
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
];

/// 控制类名是否可信：已知类、空、序号（#n）或首字母大写的自定义类。
/// 小写普通单词（"control"/"string" 之类）视为错位解析，直接判定失败。
fn plausible_class(c: &str) -> bool {
    if c.is_empty() || c.starts_with('#') {
        return true;
    }
    if !c.chars().all(|ch| ch.is_ascii() && !ch.is_ascii_control()) {
        return false;
    }
    if c.len() > 40 {
        return false;
    }
    if CLASSES.contains(&c.to_lowercase().as_str()) {
        return true;
    }
    let mut it = c.chars();
    match it.next() {
        Some(f) if f.is_ascii_uppercase() => c.chars().all(|ch| !ch.is_whitespace()),
        _ => false,
    }
}

/// 对话框模板有两种布局：DLGTEMPLATEEX（签名 0xFFFF,0x0001，项头 24 字节、DWORD 对齐）
/// 与经典 DIALOG（项头 18 字节）。两种的对齐方式在不同链接器产物里都有先例，
/// 所以每个块都按"首选对齐 → 备选对齐"依次尝试，以“刚好读到块尾”作为判定。
fn parse_dialog(pe: &Pe, leaf: &Leaf) -> Option<Vec<UiStr>> {
    let d = &pe.data;
    let end = leaf.off.checked_add(leaf.size)?;
    if end > d.len() {
        return None;
    }
    let v1 = crate::pe::rd_u16(d, leaf.off)?;
    let v2 = crate::pe::rd_u16(d, leaf.off + 2)?;
    let ex = v1 == 1 && v2 == 0xFFFF;

    let order: [u8; 3] = if ex { [1, 2, 0] } else { [0, 1, 2] };
    let mut fallback: Option<Vec<UiStr>> = None;
    for align in order {
        if let Some(v) = parse_dialog_variant(d, leaf, end, ex, align) {
            if !v.is_empty() {
                return Some(v);
            }
            if fallback.is_none() {
                fallback = Some(v);
            }
        }
    }
    fallback
}

fn parse_dialog_variant(
    d: &[u8],
    leaf: &Leaf,
    end: usize,
    ex: bool,
    align: u8,
) -> Option<Vec<UiStr>> {
    let base = leaf.off;
    // 视图比块尾多留 4 字节：最后一项的对齐补位会读到块外，但不算越界
    let view = (end + 4).min(d.len());
    let mut cur = Cur::new(&d[..view], base);

    let style: u32;
    if ex {
        cur.skip(8)?; // dlgVer(2) + signature(2) + helpID(4)
        cur.u32()?; // exStyle
        style = cur.u32()?;
    } else {
        style = cur.u32()?;
        cur.u32()?; // exStyle
    }
    let cdit = cur.u16()? as usize;
    if cdit > 200 {
        return None;
    }
    cur.skip(8)?; // x, y, cx, cy

    cur.name()?; // menu
    let (class, _) = cur.name()?;
    if !plausible_class(&class) {
        return None;
    }
    let (title, title_span) = cur.name()?;

    if style & 0x40 != 0 {
        // DS_SETFONT
        cur.skip(2)?; // point size
        if ex {
            cur.skip(4)?; // weight(2) + italic(1) + charset(1)
        }
        cur.name()?; // typeface
    }
    cur.align_n(align, base)?;

    let block = format!("DIALOG {}", leaf.name);
    let mut res = Vec::new();
    if let Some((off, units)) = title_span {
        if !title.trim().is_empty() && units <= 200 {
            res.push(UiStr {
                off,
                units,
                enc: Enc::ZeroTerm,
                text: title.clone(),
                block: block.clone(),
                kind: "dialog-title",
            });
        }
    }

    for _ in 0..cdit {
        if ex {
            cur.u32()?; // helpID
            cur.u32()?; // exStyle
            cur.u32()?; // style
            cur.skip(8)?; // x, y, cx, cy
            cur.u32()?; // id
        } else {
            cur.u32()?; // style
            cur.u32()?; // exStyle
            cur.skip(8)?; // x, y, cx, cy
            cur.u16()?; // id
        }
        let (ccl, _) = cur.name()?;
        if !plausible_class(&ccl) {
            return None;
        }
        let (ctext, span) = cur.name()?;
        let extra = cur.u16()? as usize;
        if extra > 1024 {
            return None;
        }
        cur.skip(extra)?;

        if let Some((off, units)) = span {
            if !ctext.trim().is_empty() && units <= 300 {
                res.push(UiStr {
                    off,
                    units,
                    enc: Enc::ZeroTerm,
                    text: ctext,
                    block: block.clone(),
                    kind: "dialog-item",
                });
            }
        }
        cur.align_n(align, base)?;
    }

    // 读到块尾（允许尾部 ≤16 字节填充）才算布局正确。
    // 最后一项的 DWORD 对齐补位不进块，因此允许越过块尾最多 3 字节。
    if cur.p > end {
        if cur.p - end > 3 {
            return None;
        }
    } else if end - cur.p > 16 {
        return None;
    }
    if cdit == 0 && res.is_empty() {
        return None;
    }
    Some(res)
}

// --------------------------------------------------------------- string tables

fn parse_strtab(pe: &Pe, leaf: &Leaf) -> Option<Vec<UiStr>> {
    let d = &pe.data;
    let end = leaf.off.checked_add(leaf.size)?;
    if end > d.len() {
        return None;
    }
    let block = format!("STRING {}", leaf.name);
    let mut cur = Cur::new(&d[..end], leaf.off);
    let mut res = Vec::new();
    let mut n = 0;
    while cur.p + 1 < end && n < 16 {
        let prefix_off = cur.p;
        let len = match cur.u16() {
            Some(v) => v as usize,
            None => break,
        };
        if len == 0 {
            n += 1;
            continue;
        }
        let start = cur.p;
        let bytes_end = start + len * 2;
        if bytes_end > d.len() || bytes_end > end {
            return None;
        }
        let text = decode_utf16(&d[start..bytes_end]);
        if !text.trim().is_empty() {
            res.push(UiStr {
                off: start,
                units: len,
                enc: Enc::LenPrefixed { prefix_off },
                text,
                block: block.clone(),
                kind: "string",
            });
        }
        cur.p = bytes_end;
        n += 1;
    }
    if res.is_empty() {
        None
    } else {
        Some(res)
    }
}

/// how many UTF-16 units a candidate replacement occupies
pub fn fits(candidate: &str, units: usize) -> bool {
    utf16_len(candidate) <= units
}

/// Whole-file scan for NUL-terminated wide-string literals. Many programs (µVision
/// among them) keep their dialog labels in .rdata instead of the resource section, so
/// this is the only way to reach them. `want` filters before anything is collected.
pub fn scan_file(pe: &Pe, want: &dyn Fn(&str) -> bool) -> Vec<UiStr> {
    let d = &pe.data;
    let end = d.len();
    let mut res = Vec::new();
    let mut p = 0usize;
    while p + 3 < end {
        let start = p;
        let mut units: Vec<u16> = Vec::new();
        loop {
            if p + 1 >= end {
                units.clear();
                break;
            }
            let u = u16::from_le_bytes([d[p], d[p + 1]]);
            if u == 0 {
                break;
            }
            let ok = (0x20..0x7f).contains(&u) || (0xa0..0x100).contains(&u) || u == b'\t' as u16;
            if !ok || units.len() > 400 {
                units.clear();
                break;
            }
            units.push(u);
            p += 2;
        }
        if units.len() >= 3 {
            let text = String::from_utf16_lossy(&units);
            // never touch bytes inside .rsrc: those blocks are only handled by the
            // structured parsers, where we know exactly what a string means
            let in_rsrc = start >= pe.rsrc_off && start < pe.rsrc_end;
            if !in_rsrc && want(&text) {
                res.push(UiStr {
                    off: start,
                    units: units.len(),
                    enc: Enc::ZeroTerm,
                    text,
                    block: "rdata".to_string(),
                    kind: "literal",
                });
            }
        }
        p += 2;
    }
    res
}

/// Guarded raw scan of a resource block: every NUL-terminated run of printable
/// UTF-16 characters that sits right after a NUL (or at the block start) becomes a
/// candidate. Numeric fields can never match this pattern for long, and each run is
/// written back inside its own unit window, so the block layout is untouched.
/// Sweep a menu resource for NUL-terminated captions.
/// Menu templates interleave flag/id words with the captions, so the generic
/// `scan_block` (which only accepts strings that start right after a NUL) misses
/// most items. Here every position is a candidate, and a run is accepted only
/// when it is made of printable UI characters and ends with NUL.
fn scan_menu(pe: &Pe, leaf: &Leaf) -> Vec<UiStr> {
    let d = &pe.data;
    let end = match leaf.off.checked_add(leaf.size) {
        Some(e) if e <= d.len() => e,
        _ => return Vec::new(),
    };
    let block = format!("MENU {}", leaf.name);
    let mut res = Vec::new();
    let mut p = leaf.off;
    while p + 6 <= end {
        let start = p;
        let mut units: Vec<u16> = Vec::new();
        let mut q = p;
        loop {
            if q + 1 >= end {
                units.clear();
                break;
            }
            let u = u16::from_le_bytes([d[q], d[q + 1]]);
            if u == 0 {
                break;
            }
            let ok = (0x20..0x7f).contains(&u) || (0xa0..0x100).contains(&u) || u == b'\t' as u16;
            if !ok || units.len() > 240 {
                units.clear();
                break;
            }
            units.push(u);
            q += 2;
        }
        if units.is_empty() {
            p += 2;
            continue;
        }
        if units.len() >= 3 {
            let text = String::from_utf16_lossy(&units);
            if text.trim().len() >= 3 {
                res.push(UiStr {
                    off: start,
                    units: units.len(),
                    enc: Enc::ZeroTerm,
                    text,
                    block: block.clone(),
                    kind: "menu",
                });
            }
        }
        p = q + 2;
    }
    res
}

fn scan_block(pe: &Pe, leaf: &Leaf, kind: &'static str) -> Vec<UiStr> {
    let d = &pe.data;
    let end = match leaf.off.checked_add(leaf.size) {
        Some(e) if e <= d.len() => e,
        _ => return Vec::new(),
    };
    let block = format!("{} {}", if kind == "dialog-scan" { "DIALOG" } else { "MENU" }, leaf.name);
    let mut res = Vec::new();
    let mut p = leaf.off;
    while p + 1 < end {
        // must start right after a NUL unit, or at the very beginning of the block
        if p != leaf.off {
            let prev = u16::from_le_bytes([d[p - 2], d[p - 1]]);
            if prev != 0 {
                p += 2;
                continue;
            }
        }
        let start = p;
        let mut units: Vec<u16> = Vec::new();
        loop {
            if p + 1 >= end {
                units.clear();
                break;
            }
            let u = u16::from_le_bytes([d[p], d[p + 1]]);
            if u == 0 {
                break;
            }
            let ok = (0x20..0x7f).contains(&u) || (0xa0..0x100).contains(&u) || u == b'\t' as u16;
            if !ok || units.len() > 240 {
                units.clear();
                break;
            }
            units.push(u);
            p += 2;
        }
        if units.len() >= 3 {
            let text = String::from_utf16_lossy(&units);
            if text.trim().len() >= 3 {
                res.push(UiStr {
                    off: start,
                    units: units.len(),
                    enc: Enc::ZeroTerm,
                    text,
                    block: block.clone(),
                    kind,
                });
            }
        }
        // skip past the terminator we stopped on
        if p + 1 < end && u16::from_le_bytes([d[p], d[p + 1]]) == 0 {
            p += 2;
        } else {
            p += 2;
        }
    }
    res
}
