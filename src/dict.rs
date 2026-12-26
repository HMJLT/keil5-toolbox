//! Dictionary + accelerator-aware rendering.
//!
//! Dict format: TAB-separated `english<TAB>chinese`, `#` starts a comment line.
//! Keys are matched *normalized* (no `&`, no `\t...` shortcut tail, no trailing `...`,
//! lowercase), so one entry covers `&Save`, `Save\tCtrl+S` and `Save...` alike.

use std::collections::HashMap;

pub struct Dict {
    map: HashMap<String, String>,
}

impl Dict {
    #[allow(dead_code)]
    pub fn empty() -> Dict {
        Dict {
            map: HashMap::new(),
        }
    }

    pub fn parse(text: &str) -> Dict {
        let mut map = HashMap::new();
        // 兼容带 BOM 的 UTF-8（Excel / 记事本另存会加 BOM，不去掉会让第一行 key 失效）
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            let line = line.strip_prefix('\u{feff}').unwrap_or(line);
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            let mut it = line.splitn(2, '\t');
            let en = it.next().unwrap_or("").trim();
            let cn = it.next().unwrap_or("").trim();
            if en.is_empty() || cn.is_empty() {
                continue;
            }
            map.insert(normalize(en), cn.to_string());
        }
        Dict { map }
    }

    pub fn merge(&mut self, other: Dict) {
        for (k, v) in other.map {
            self.map.insert(k, v);
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn entries(&self) -> impl Iterator<Item = (&String, &String)> {
        self.map.iter()
    }

    pub fn lookup(&self, raw: &str) -> Option<&String> {
        self.map.get(&normalize(raw))
    }
}

/// normalization used for both dictionary keys and runtime lookups
pub fn normalize(raw: &str) -> String {
    // µVision packs tooltips as "tooltip text\nmenu caption" in one string; the
    // visible caption is the last segment
    let head = match raw.rfind('\n') {
        Some(i) => &raw[i + 1..],
        None => raw,
    };
    let head = match head.find('\t') {
        Some(i) => &head[..i],
        None => head,
    };
    let mut s = String::with_capacity(head.len());
    for ch in head.chars() {
        if ch != '&' {
            s.push(ch);
        }
    }
    let mut t = s.trim().to_string();
    while t.ends_with("...") {
        t.truncate(t.len() - 3);
    }
    // some Keil strings carry a trailing "\r" or stray spaces
    t.trim_end_matches(['\r', ' ']).to_lowercase()
}

/// split accelerator marker: returns (text without '&', accelerator char)
fn split_accel(head: &str) -> (String, Option<char>) {
    let chars: Vec<char> = head.chars().collect();
    let mut text = String::with_capacity(head.len());
    let mut accel = None;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' && i + 1 < chars.len() {
            if chars[i + 1] == '&' {
                text.push('&');
                i += 2;
                continue;
            }
            if accel.is_none() {
                accel = Some(chars[i + 1]);
            } else {
                text.push(chars[i + 1]);
            }
            i += 2;
            continue;
        }
        text.push(chars[i]);
        i += 1;
    }
    (text, accel)
}

/// Build the localized string for `raw` using `cn` as the body.
/// Keeps the `\tCtrl+S` tail untouched, keeps a trailing `...` for dialogs,
/// and turns the original accelerator into the Windows-Chinese `(&X)` form.
pub fn render(raw: &str, cn: &str) -> String {
    render_inner(raw, cn, true)
}

/// 按"槽位容量"生成译文：优先带加速键；超长则退一步丢掉 `(&X)` 再试；
/// 还放不下就返回 None，由上层记为"超长/跳过"。
pub fn render_fit(raw: &str, cn: &str, cap: usize) -> Option<(String, bool)> {
    let full = render_inner(raw, cn, true);
    if full.encode_utf16().count() <= cap {
        return Some((full, false));
    }
    let plain = render_inner(raw, cn, false);
    if plain.encode_utf16().count() <= cap {
        // plain 与 full 不同，说明确实丢了 `(&X)`
        return Some((plain.clone(), plain != full));
    }
    None
}

pub fn render_inner(raw: &str, cn: &str, keep_accel: bool) -> String {
    // keep a leading "tooltip\n" prefix intact and only localize the caption
    let (prefix, body) = match raw.rfind('\n') {
        Some(i) => (&raw[..i + 1], &raw[i + 1..]),
        None => ("", raw),
    };
    let (head, tail) = match body.find('\t') {
        Some(i) => (&body[..i], &body[i..]),
        None => (body, ""),
    };
    let (text, accel) = split_accel(head);
    let ellipsis = text.trim_end().ends_with("...");

    // 省略号位置统一："打开(&O)..."，永远在加速键之后；
    // 该不该有，只看原文有没有（原文有=会弹对话框）。译文里自带的先削掉，避免重复。
    let mut body = cn.trim_end().to_string();
    while body.ends_with("...") {
        body.truncate(body.len() - 3);
    }
    body = body.trim_end().to_string();

    // 译文自己写了 (&X) 就以它为准：否则会和原文的加速键叠成 "外设(&P)(&R)"
    let mut cn_accel: Option<char> = None;
    if body.ends_with(')') {
        if let Some(i) = body.rfind("(&") {
            let inner = &body[i + 2..body.len() - 1];
            let mut it = inner.chars();
            if let (Some(c), None) = (it.next(), it.next()) {
                if c.is_ascii_alphabetic() {
                    cn_accel = Some(c);
                    body.truncate(i);
                    body = body.trim_end().to_string();
                }
            }
        }
    }
    let accel = cn_accel.or(accel);

    let mut out = String::with_capacity(prefix.len() + body.len() + 8);
    out.push_str(prefix);
    out.push_str(&body);
    if let Some(c) = accel {
        if keep_accel {
            out.push_str("(&");
            out.push(c.to_ascii_uppercase());
            out.push(')');
        }
    }
    if ellipsis {
        out.push_str("...");
    }
    out.push_str(tail);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accel_and_tail() {
        assert_eq!(render("&Save\tCtrl+S", "保存"), "保存(&S)\tCtrl+S");
        assert_eq!(render("&Options for Target...", "目标选项"), "目标选项(&O)...");
        assert_eq!(render("Save A&ll", "全部保存"), "全部保存(&L)");
        assert_eq!(normalize("&Rebuild all target files"), "rebuild all target files");
    }

    #[test]
    fn ellipsis_follows_source() {
        // 原文无 "..."：译文里的省略号要削掉
        assert_eq!(render("&Save", "保存..."), "保存(&S)");
        // 原文有 "..."：译文没写也要补上
        assert_eq!(render("&Open...", "打开"), "打开(&O)...");
        // 两边都有：不重复
        assert_eq!(render("&Open...", "打开..."), "打开(&O)...");
    }
}
