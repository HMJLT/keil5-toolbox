//! 菜单布局状态接管层。
//!
//! µVision 用 MFC 的 customization 机制把“菜单/工具栏的名字与位置”缓存在注册表：
//!
//!   HKCU\Software\Keil\µVision5\DefaultBuild\CommandManager
//!   HKCU\Software\Keil\µVision5\DefaultBuild\ControlBars-Summary
//!   HKCU\Software\Keil\µVision5\DefaultDebug\CommandManager
//!   HKCU\Software\Keil\µVision5\DefaultDebug\ControlBars-Summary
//!
//! 这些缓存里存的是**英文菜单名**。汉化后 exe 里的菜单标题变成中文，MFC 启动时
//! 拿缓存和模板对不上，就弹
//!
//!   The top level menu '' already exists. Menu could not be added.
//!
//! 并卡在模态框上（已实测：删掉这四个键即可正常启动）。
//!
//! 做法不做“删除”，而是**改名**：`CommandManager` → `CommandManager.keilcn-off`。
//! 数据一个字节都不丢，revert 时再改回原名，用户的自定义布局也随之回来 —— 完全可逆。
//!
//! 实现要点：`µ` 这个字符经 String 往返（尤其经过控制台/编码转换）会被破坏，
//! 所以全程用**注册表句柄 + 原始 UTF-16 名字**逐级下钻，不做任何路径字符串拼接。

use std::io;

use crate::out;

type Hkey = isize;

// 预定义根键 HKEY_CURRENT_USER = 0x80000001
const HKEY_CURRENT_USER: Hkey = 0x8000_0001u32 as Hkey;
const KEY_READ: u32 = 0x0002_0019;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;
const ERROR_SUCCESS: i32 = 0;

/// 停用后缀：带这个后缀的键表示“已被本工具临时挂起”
pub const OFF_SUFFIX: &str = ".keilcn-off";

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hkey: Hkey,
        sub_key: *const u16,
        options: u32,
        sam: u32,
        result: *mut Hkey,
    ) -> i32;
    fn RegCloseKey(hkey: Hkey) -> i32;
    fn RegEnumKeyExW(
        hkey: Hkey,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        class_len: *mut u32,
        last_write: *mut u64,
    ) -> i32;
    fn RegRenameKey(hkey: Hkey, old_name: *const u16, new_name: *const u16) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 打开 HKCU 下的绝对路径（只用于 "Software\Keil" 这种纯 ASCII 前缀）
fn open_abs(path: &str, sam: u32) -> Option<Hkey> {
    let w = wide(path);
    let mut h: Hkey = 0;
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w.as_ptr(), 0, sam, &mut h) };
    if rc == ERROR_SUCCESS {
        Some(h)
    } else {
        None
    }
}

/// 用句柄 + 原始 UTF-16 名字打开子键（不经过 String，避免 µ 被弄坏）
fn open_rel(parent: Hkey, name_utf16: &[u16], sam: u32) -> Option<Hkey> {
    let mut buf: Vec<u16> = name_utf16.to_vec();
    buf.push(0);
    let mut h: Hkey = 0;
    let rc = unsafe { RegOpenKeyExW(parent, buf.as_ptr(), 0, sam, &mut h) };
    if rc == ERROR_SUCCESS {
        Some(h)
    } else {
        None
    }
}

fn close(h: Hkey) {
    unsafe {
        RegCloseKey(h);
    }
}

/// 枚举子键名，原样返回 UTF-16（不转 String）
fn subkeys(h: Hkey) -> Vec<Vec<u16>> {
    let mut out = Vec::new();
    let mut buf = [0u16; 512];
    let mut idx = 0u32;
    loop {
        let mut len = buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                h,
                idx,
                buf.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        out.push(buf[..len as usize].to_vec());
        idx += 1;
    }
    out
}

fn eq_ascii(name: &[u16], s: &str) -> bool {
    let want: Vec<u16> = s.encode_utf16().collect();
    name == want.as_slice()
}

/// 名字是否以 s 结尾（按 UTF-16 码元比较，s 只含 ASCII）
fn ends_with_ascii(name: &[u16], s: &str) -> bool {
    let want: Vec<u16> = s.encode_utf16().collect();
    name.len() >= want.len() && &name[name.len() - want.len()..] == want.as_slice()
}

fn rename_child(parent: Hkey, old: &[u16], new_name: &str) -> io::Result<()> {
    let old_z = {
        let mut v = old.to_vec();
        v.push(0);
        v
    };
    let new_z = wide(new_name);
    let rc = unsafe { RegRenameKey(parent, old_z.as_ptr(), new_z.as_ptr()) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Other,
            format!("重命名子键失败（Win32 错误码 {}）", rc),
        ))
    }
}

/// 可显示的键名（仅用于打印）。名字里可能有无法解码的残码，交给 out::safe_name 处理。
#[allow(dead_code)]
pub fn vision_key() -> Option<String> {
    let roots = vision_roots();
    roots.first().map(|n| out::safe_name(n))
}

fn vision_roots() -> Vec<Vec<u16>> {
    let Some(hk) = open_abs("Software\\Keil", KEY_READ) else {
        return Vec::new();
    };
    let names = subkeys(hk);
    close(hk);
    names
        .into_iter()
        .filter(|n| ends_with_ascii(n, "ision5"))
        .collect()
}

/// 在对每个 (profile, child) 上执行闭包，句柄在闭包返回后关闭。
///
/// 注意：注册表里可能存在**多个**形如 `*ision5` 的产品根键（µ 被中文代码页转换后
/// 留下的名字已经不是 µVision5 了），每个都要扫，否则会漏掉真正带布局缓存的那些。
fn for_each_child<F: FnMut(Hkey, &str, &str)>(sam: u32, mut f: F) -> usize {
    let Some(hkeil) = open_abs("Software\\Keil", sam) else {
        return 0;
    };
    let roots = vision_roots();
    let dbg = std::env::var("KEILCN_DEBUG").is_ok();

    let mut n = 0;
    for root in &roots {
        if dbg {
            sayeln!(
                "[dbg] 产品根键 {} 个，当前 = {}",
                roots.len(),
                out::safe_name(root)
            );
        }
        let Some(hroot) = open_rel(hkeil, root, sam) else {
            if dbg {
                sayeln!("[dbg] 打不开根键 {}", out::safe_name(root));
            }
            continue;
        };
        for profile in ["DefaultBuild", "DefaultDebug"] {
            let pname: Vec<u16> = profile.encode_utf16().collect();
            let Some(hprof) = open_rel(hroot, &pname, sam) else {
                continue;
            };
            for child in ["CommandManager", "ControlBars-Summary"] {
                f(hprof, profile, child);
                n += 1;
            }
            close(hprof);
        }
        close(hroot);
    }
    close(hkeil);
    n
}

pub fn status() -> String {
    let roots = vision_roots();
    if roots.is_empty() {
        return "菜单状态缓存：未找到 HKCU\\Software\\Keil\\*ision5（µVision 可能从未运行过）\n".into();
    }
    let mut rows: Vec<String> = Vec::new();
    let mut live = 0;
    let mut off = 0;
    let visited = for_each_child(KEY_READ, |hprof, profile, child| {
        let names = subkeys(hprof);
        let has_live = names.iter().any(|n| eq_ascii(n, child));
        let has_off = names.iter().any(|n| ends_with_ascii(n, OFF_SUFFIX) && {
            let mut want: Vec<u16> = child.encode_utf16().collect();
            want.extend(OFF_SUFFIX.encode_utf16());
            n.as_slice() == want.as_slice()
        });
        let s = match (has_live, has_off) {
            (true, _) => {
                live += 1;
                "启用（英文缓存）"
            }
            (false, true) => {
                off += 1;
                "已挂起（revert 会恢复）"
            }
            _ => "不存在",
        };
        rows.push(format!(
            "{}  {}  {}\n",
            out::pad(profile, 13),
            out::pad(child, 20),
            s
        ));
    });

    let names: Vec<String> = roots
        .iter()
        .map(|r| {
            let (pretty, _raw) = out::pretty_root(r);
            let esc = out::escape_name(r);
            if esc.contains("<U+FFFD>") {
                format!("{}（乱码副本）", pretty)
            } else if pretty != esc {
                format!("{}（原字 {}）", pretty, esc.chars().next().unwrap_or('?'))
            } else {
                pretty
            }
        })
        .collect();
    let mut head = String::new();
    head.push_str(&format!(
        "菜单状态缓存：共 {} 个产品根键，启用 {} 个，已挂起 {} 个（扫描入口 {} 个）\n",
        roots.len(),
        live,
        off,
        visited
    ));
    head.push_str(&format!(
        "  HKCU\\Software\\Keil\\{}\n",
        names.join("  /  ")
    ));
    // 原始键名和显示名不一致时，把原始名字也列出来，方便自己用 regedit 核对
    let raws: Vec<String> = roots
        .iter()
        .map(|r| out::escape_name(r))
        .collect();
    if !raws.is_empty() {
        head.push_str(&format!(
            "  原始键名字节：{}\n",
            raws.join("  /  ")
        ));
        head.push_str(
            "  备注：µVision 在中文代码页下把 µ(0xB5) 和后面的 V 一起按 GBK 解释，键名实际存成了上面这个字；\n        工具按 *ision5 后缀识别，显示统一还原成 µVision5，不影响功能。\n",
        );
    }
    head.push_str(&format!(
        "  {}  {}  {}\n",
        out::pad("配置文件", 13),
        out::pad("子键", 20),
        "状态"
    ));
    for row in &rows {
        head.push_str("  ");
        head.push_str(row);
    }
    if rows.is_empty() {
        head.push_str("  （DefaultBuild / DefaultDebug 均不存在，µVision 还没保存过布局）\n");
    }
    head
}

/// 停用状态缓存（apply 前自动调用）。已经停用的跳过。
pub fn suspend() -> io::Result<usize> {
    let mut err: Option<io::Error> = None;
    let mut done = 0usize;
    for_each_child(KEY_ALL_ACCESS, |hprof, _profile, child| {
        let names = subkeys(hprof);
        if !names.iter().any(|n| eq_ascii(n, child)) {
            return; // 不存在或已挂起
        }
        let name: Vec<u16> = child.encode_utf16().collect();
        match rename_child(hprof, &name, &format!("{}{}", child, OFF_SUFFIX)) {
            Ok(()) => done += 1,
            Err(e) => err = Some(e),
        }
    });
    if let Some(e) = err {
        if done == 0 {
            return Err(e);
        }
    }
    Ok(done)
}

/// 恢复状态缓存（revert 后自动调用）。没被挂起的跳过。
pub fn restore() -> io::Result<usize> {
    let mut err: Option<io::Error> = None;
    let mut done = 0usize;
    for_each_child(KEY_ALL_ACCESS, |hprof, _profile, child| {
        let names = subkeys(hprof);
        let off_name: Vec<u16> = {
            let mut v: Vec<u16> = child.encode_utf16().collect();
            v.extend(OFF_SUFFIX.encode_utf16());
            v
        };
        if !names.iter().any(|n| n.as_slice() == off_name.as_slice()) {
            return;
        }
        // 原名已被重新创建（用户重装/重置过布局）就不覆盖
        if names.iter().any(|n| eq_ascii(n, child)) {
            return;
        }
        match rename_child(hprof, &off_name, child) {
            Ok(()) => done += 1,
            Err(e) => err = Some(e),
        }
    });
    if let Some(e) = err {
        if done == 0 {
            return Err(e);
        }
    }
    Ok(done)

}
