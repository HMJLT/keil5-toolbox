//! µVision 5.43 是 **ANSI（窄字符）构建**：整个 exe 只导入 `*A` 版 API，
//! `RT_STRING` 里的界面文本由它自己的代码从 UTF-16 转成窄字节，实测这条转换
//! 走的是 **CP1252**（西文代码页）——所以直接写真实汉字，落地就变成 `?`：
//! 菜单栏 `&File→文件` 显示成 `??`，两个中文菜单名还会撞键（都变成 `??`），
//! 于是弹 `The top level menu '??' already exists` 直接崩在启动。
//!
//! 但界面最终是由 **Windows** 按当前 ANSI 代码页（本机 936/GBK）解释这些字节的。
//! 所以只要让"落地的字节"恰好是 GBK，界面就能正确显示中文：
//!
//! ```text
//! 汉字 "文" --(GBK)--> 0xCE 0xC4 --(按 CP1252 反查)--> U+00CE U+00C4
//!                          ↑                                    │
//!                          └──── µVision 用 CP1252 转窄字节 ─────┘
//! ```
//!
//! 这就是 `native()` 做的事：把译文换成"走私形态"。副作用是 UTF-16 单元数
//! 变成每汉字 2 个（GBK 双字节），槽位不够时交给整块重排处理。
//!
//! 另一类资源不用走私：`RT_MENU`（LoadMenuA）和 `RT_DIALOG`
//! （CreateDialogIndirectParamA）由 Windows 自己按 CP936 转换模板里的 UTF-16，
//! 直接写真实汉字反而正确 —— 实测对话框按钮"确定"原样显示。

#[link(name = "kernel32")]
extern "system" {
    fn WideCharToMultiByte(
        cp: u32,
        flags: u32,
        wide: *const u16,
        wlen: i32,
        narrow: *mut u8,
        nlen: i32,
        def: *const u8,
        used: *mut i32,
    ) -> i32;
}

pub const GBK: u32 = 936;

/// 把字符串转成 GBK 字节（不可表示的字符会被 Windows 的 best-fit 处理成 '?'）
pub fn to_gbk(s: &str) -> Option<Vec<u8>> {
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut out = vec![0u8; w.len() * 2 + 16];
    let n = unsafe {
        WideCharToMultiByte(
            GBK,
            0,
            w.as_ptr(),
            w.len() as i32,
            out.as_mut_ptr(),
            out.len() as i32,
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if n <= 0 {
        return None;
    }
    out.truncate(n as usize);
    Some(out)
}

/// CP1252 在 0x80–0x9F 段是"微软扩展"，不能按 Latin-1 处理。
/// 0x81 / 0x8D / 0x8F / 0x90 / 0x9D 在该代码页里没有定义，返回 None。
fn cp1252_to_uni(b: u8) -> Option<u16> {
    Some(match b {
        0x00..=0x7F => b as u16,
        0x80 => 0x20AC,
        0x82 => 0x201A,
        0x83 => 0x0192,
        0x84 => 0x201E,
        0x85 => 0x2026,
        0x86 => 0x2020,
        0x87 => 0x2021,
        0x88 => 0x02C6,
        0x89 => 0x2030,
        0x8A => 0x0160,
        0x8B => 0x2039,
        0x8C => 0x0152,
        0x8E => 0x017D,
        0x91 => 0x2018,
        0x92 => 0x2019,
        0x93 => 0x201C,
        0x94 => 0x201D,
        0x95 => 0x2022,
        0x96 => 0x2013,
        0x97 => 0x2014,
        0x98 => 0x02DC,
        0x99 => 0x2122,
        0x9A => 0x0161,
        0x9B => 0x203A,
        0x9C => 0x0153,
        0x9E => 0x017E,
        0x9F => 0x0178,
        0xA0..=0xFF => b as u16,
        // 0x81 0x8D 0x8F 0x90 0x9D：CP1252 未定义，Windows 转会压成 '?'
        _ => return None,
    })
}

/// 这些 DIALOG 的标题不会变成窗口标题栏，而是被 µVision 取出来当 **多页对话框的页签名**
/// （Options for Target 顶部那排）。页签文本走的是 CP1252 窄字符转换，必须走私；
/// 其余对话框标题由 `CreateDialogIndirectParamA` 交给 Windows 按 CP936 转换，写真汉字才正确。
/// 走私写进真窗口标题会变成 `×Ô¶¨Òå` 一类的乱码，所以这里必须是白名单而不是"全部标题"。
const TAB_PAGES: &[u32] = &[
    209, // Debug   调试
    443, // Device  器件
    446, // Utilities 工具
    451, // Target  目标
    453, // Output  输出
    459, // Asm     汇编（槽位只够 4 单元，走私放不下，实际保留英文 Asm）
    461, // Linker  链接器
    462, // Listing 列表
    483, // Target  目标（页签实际取用的那一份）
    510, // User    用户
    178, // Target  多语言副本
    183, // Target  多语言副本
    163, // Target  多语言副本
    142, // Target  多语言副本
    32709, // Target 多语言副本
    500, // Target  多语言副本
];

fn is_tab_page(block: &str) -> bool {
    block
        .strip_prefix("DIALOG ")
        .and_then(|n| n.trim().parse::<u32>().ok())
        .map_or(false, |id| TAB_PAGES.contains(&id))
}

/// 把译文变成"程序落盘后正好是 GBK 字节"的走私形态。
///
/// - `string`（RT_STRING）：走私。µVision 自己用 CP1252 转窄字节，直接写汉字会变成 `?`。
/// - `dialog-title`：**只有页签对话框**（`TAB_PAGES`）走私；普通对话框标题由系统按 CP936
///   转换，写真汉字即可 —— 对它们走私反而会显示成 `×Ô¶¨Òå¹¤¾ß²Ëµ¥` 这种乱码。
/// - 其它（menu / 对话框内控件 / rdata 字面量）：原样返回真实汉字。
pub fn native(kind: &str, block: &str, s: &str) -> Result<String, char> {
    let smuggle = kind == "string" || (kind == "dialog-title" && is_tab_page(block));
    if !smuggle {
        return Ok(s.to_string());
    }
    let bytes = match to_gbk(s) {
        Some(b) => b,
        None => return Err('?'),
    };
    let mut out = String::with_capacity(bytes.len());
    for b in bytes {
        // 0x81 / 0x8D / 0x8F / 0x90 / 0x9D 在 CP1252 里没有定义，µVision 转窄字节时
        // 会压成 '?'，界面就会出现 "¡À¨¤¨°?¦Ì£¤???t" 这类半截乱码。
        // 与其写一半坏一半，不如整条放弃（调用方会保留英文原文）。
        let u = match cp1252_to_uni(b) {
            Some(u) => u,
            None => return Err('?'),
        };
        match char::from_u32(u as u32) {
            Some(c) => out.push(c),
            None => return Err('?'),
        }
    }
    Ok(out)
}

/// 反向：走私形态 → 真实中文（给 verify / 调试看）
pub fn un_native(s: &str) -> String {
    let mut bytes: Vec<u8> = Vec::with_capacity(s.len());
    let mut clean = true;
    for c in s.chars() {
        let u = c as u32;
        if u < 0x80 {
            bytes.push(u as u8);
            continue;
        }
        let b = (0x80u16..=0xFF)
            .find(|&b| cp1252_to_uni(b as u8).map(|x| x as u32) == Some(u) || b as u32 == u);
        match b {
            Some(b) => bytes.push(b as u8),
            None => {
                clean = false;
                bytes.push(b'?');
            }
        }
    }
    if !clean {
        return s.to_string();
    }
    // GBK 解码：借用 API 反向
    decode_gbk(&bytes)
}

fn decode_gbk(b: &[u8]) -> String {
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(
            cp: u32,
            flags: u32,
            narrow: *const u8,
            nlen: i32,
            wide: *mut u16,
            wlen: i32,
        ) -> i32;
    }
    let mut out = vec![0u16; b.len() + 8];
    let n = unsafe {
        MultiByteToWideChar(
            GBK,
            0,
            b.as_ptr(),
            b.len() as i32,
            out.as_mut_ptr(),
            out.len() as i32,
        )
    };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&out[..n as usize])
}