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
            RT_MENU => match parse_menu(pe, &leaf) {
                Some(mut v) => {
                    st.menu_ok += 1;
                    out.append(&mut v);
                }
                // A printable command ID can look like part of a caption.
                // Even a raw scan cannot safely distinguish the fields.
                None => st.menu_bad += 1,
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
                        eprintln!(
                            "DLG-BAD name={} size={} off={:#x} | {}",
                            leaf.name, leaf.size, leaf.off, hex
                        );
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
    let mut cur = Cur::new(&d[..end], leaf.off);
    let version = cur.u16()?;
    let offset = cur.u16()? as usize;
    match version {
        0 if offset % 2 == 0 => {}
        1 if offset >= 4 && offset % 4 == 0 => {}
        _ => return None,
    }
    // Both formats count from the end of the first two WORDs. For MENUEX
    // this also skips the DWORD help ID in the header.
    cur.skip(offset)?;
    let mut res = Vec::new();
    let block = format!("MENU {}", leaf.name);
    menu_items(&mut cur, leaf.off, version == 1, &block, 0, &mut res)?;
    let tail = &d[cur.p..end];
    if tail.len() > 3 || tail.iter().any(|&b| b != 0) {
        return None;
    }
    Some(res)
}

fn menu_items(
    cur: &mut Cur,
    base: usize,
    extended: bool,
    block: &str,
    depth: usize,
    out: &mut Vec<UiStr>,
) -> Option<()> {
    if depth > 32 {
        return None;
    }
    loop {
        let (popup, last) = if extended {
            cur.align_n(1, base)?;
            cur.skip(12)?; // type, state, command ID
            let info = cur.u16()?;
            (info & 1 != 0, info & 0x80 != 0)
        } else {
            let flags = cur.u16()?;
            let popup = flags & 0x10 != 0;
            if !popup {
                cur.u16()?; // command ID, including separators
            }
            (popup, flags & 0x80 != 0)
        };
        let off = cur.p;
        let (text, units, _) = cur.z()?;
        if !text.trim().is_empty() {
            out.push(UiStr {
                off,
                units,
                enc: Enc::ZeroTerm,
                text,
                block: block.to_string(),
                kind: "menu",
            });
        }
        if popup {
            if extended {
                cur.align_n(1, base)?;
                cur.u32()?; // popup help ID precedes its children
            }
            menu_items(cur, base, extended, block, depth + 1, out)?;
        }
        if last {
            return Some(());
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
fn scan_block(pe: &Pe, leaf: &Leaf, kind: &'static str) -> Vec<UiStr> {
    let d = &pe.data;
    let end = match leaf.off.checked_add(leaf.size) {
        Some(e) if e <= d.len() => e,
        _ => return Vec::new(),
    };
    let block = format!(
        "{} {}",
        if kind == "dialog-scan" {
            "DIALOG"
        } else {
            "MENU"
        },
        leaf.name
    );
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
        // Skip the terminator or the word that broke the run.
        p += 2;
    }
    res
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    fn parse(words: &[u16]) -> Option<Vec<UiStr>> {
        let data: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let leaf = Leaf {
            typ: RT_MENU,
            name: "123".into(),
            lang: 0x409,
            off: 0,
            size: data.len(),
        };
        let pe = Pe {
            data,
            sections: vec![],
            rsrc_off: 0,
            rsrc_end: leaf.size,
            machine: 0,
            timestamp: 0,
            is_64: false,
        };
        parse_menu(&pe, &leaf)
    }

    #[test]
    fn classic_keeps_printable_ids_out_of_captions_and_handles_submenus() {
        let menu = parse(&[
            0, 2, 0x1234, // header and extra WORD
            0x10, 70, 0, // popup F
            0, 65, 79, 75, 0, // ordinary command, ID 'A', caption OK
            0x80, 0, 0, // last child, a separator
            0x80, 66, 0x4e2d, 0x6587, 0, // last sibling, ID 'B'
        ])
        .unwrap();
        let labels: Vec<_> = menu.iter().map(|s| (s.off, s.text.as_str())).collect();
        assert_eq!(labels, [(8, "F"), (16, "OK"), (32, "中文")]);
    }

    #[test]
    fn extended_reads_popup_flag_after_id_and_aligns_help_id() {
        let menu = parse(&[
            1, 4, 0, 0, 0, 0, 0, 0, 42, 0, 0x81, 70, 0, 0, // popup and alignment
            12, 0, // help ID
            0, 0, 0, 0, 65, 0, 0x80, 79, 75, 0,
        ])
        .unwrap();
        assert_eq!(menu.len(), 2);
        assert_eq!(menu[0].text, "F");
        assert_eq!(menu[1].text, "OK");
        assert_eq!(menu[1].off, 46);
    }

    #[test]
    fn incomplete_or_unknown_templates_do_not_yield_partial_edits() {
        for words in [
            &[0, 0, 0, 1, 70, 0][..],    // no final item
            &[0, 0, 0x80, 1, 70],        // no terminator
            &[0, 0, 0x90, 70, 0],        // no submenu
            &[0, 0, 0x80, 1, 70, 0, 40], // trailing metadata
            &[2, 0, 0x80, 1, 70, 0],     // unknown version
            &[1, 0, 0, 0],               // missing MENUEX header
        ] {
            assert!(parse(words).is_none(), "{words:?}");
        }
    }
}
