//! 目标程序的 DPI 兼容标记（Windows 的 "AppCompatFlags\Layers"）。
//!
//! 为什么要这一层：
//! µVision 这类 2005 年代的 MFC 程序，manifest 里没有 `dpiAware`，在 150% 缩放屏上
//! 会被 Windows 做"整窗位图拉伸"。菜单是 MFC 自绘的弹出窗口，它新建的离屏位图
//! 在尺寸刚变过的那几帧还没有内容，系统就用窗口快照（也就是主窗口画面）去填，
//! 于是偶尔看到"菜单里显示整个窗口的镜像"。
//!
//! 给 exe 打上 `HIGHDPIAWARE`（= 右键属性 → 兼容性 → 替代高 DPI 缩放行为 → 应用程序）
//! 之后，程序按物理像素自己绘制，菜单不再被拉伸，这种首帧残影就没了。
//! 代价是界面不再被系统放大，在 150% 屏上会小一圈 —— 所以做成开关，用户自己取舍。
//!
//! 只写 HKCU（当前用户），不需要管理员；只动 `Layers` 下目标 exe 的那一个值，
//! 其它 exe 的兼容性设置、以及本条值里的其它标记都原样保留。

use std::io;
use std::path::{Path, PathBuf};

type Hkey = isize;

const HKEY_CURRENT_USER: Hkey = 0x8000_0001u32 as Hkey;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;
const REG_SZ: u32 = 1;
const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_MORE_DATA: i32 = 234;

const LAYERS: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";

/// 关闭 DPI 虚拟化的那个标记
pub const DPI_FLAG: &str = "HIGHDPIAWARE";

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hkey: Hkey,
        sub_key: *const u16,
        options: u32,
        sam: u32,
        result: *mut Hkey,
    ) -> i32;
    fn RegCreateKeyExW(
        hkey: Hkey,
        sub_key: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        sam: u32,
        sa: *const std::ffi::c_void,
        result: *mut Hkey,
        disposition: *mut u32,
    ) -> i32;
    fn RegCloseKey(hkey: Hkey) -> i32;
    fn RegQueryValueExW(
        hkey: Hkey,
        name: *const u16,
        reserved: *mut u32,
        ty: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        hkey: Hkey,
        name: *const u16,
        reserved: u32,
        ty: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegDeleteValueW(hkey: Hkey, name: *const u16) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 注册表里的值名用完整路径；去掉 canonicalize 带出来的 `\\?\` 前缀，
/// 统一成 `C:\Keil_v5\UV4\UV4.exe` 这种 Windows 习惯写法。
pub fn value_name(exe: &Path) -> PathBuf {
    let abs = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let s = abs.to_string_lossy().to_string();
    let s = s.strip_prefix(r"\\?\").map(|x| x.to_string()).unwrap_or(s);
    PathBuf::from(s)
}

fn open_layers(sam: u32) -> Option<Hkey> {
    let w = wide(LAYERS);
    let mut h: Hkey = 0;
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w.as_ptr(), 0, sam, &mut h) };
    if rc == ERROR_SUCCESS {
        Some(h)
    } else {
        None
    }
}

fn create_layers() -> io::Result<Hkey> {
    let w = wide(LAYERS);
    let mut h: Hkey = 0;
    let mut disp = 0u32;
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_ALL_ACCESS,
            std::ptr::null(),
            &mut h,
            &mut disp,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(h)
    } else {
        Err(io::Error::new(
            io::ErrorKind::Other,
            format!("无法打开注册表 Layers 键（Win32 错误码 {}）", rc),
        ))
    }
}

/// 读目标 exe 当前的兼容层值，例如 `~ HIGHDPIAWARE`；没有则为 None。
pub fn get_layer(exe: &Path) -> Option<String> {
    let h = open_layers(KEY_READ)?;
    let name = wide(&value_name(exe).to_string_lossy());
    let mut ty = 0u32;
    let mut len = 0u32;
    let rc = unsafe {
        RegQueryValueExW(
            h,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
        unsafe { RegCloseKey(h) };
        return None;
    }
    let units = (len as usize / 2).max(1);
    let mut buf = vec![0u16; units];
    let mut len2 = len;
    let rc = unsafe {
        RegQueryValueExW(
            h,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut len2,
        )
    };
    unsafe { RegCloseKey(h) };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let n = (len2 as usize / 2).min(buf.len());
    let s: String = String::from_utf16_lossy(&buf[..n]);
    Some(s.trim_end_matches('\0').to_string())
}

/// 写/删兼容层值。`value == None` 表示删掉这条 exe 的记录。
pub fn set_layer(exe: &Path, value: Option<&str>) -> io::Result<()> {
    let h = create_layers()?;
    let name = wide(&value_name(exe).to_string_lossy());
    let rc = match value {
        Some(v) => {
            let data = wide(v);
            // wide() 已带结尾 0；RegSetValueEx 的 cbData 含结尾 NUL
            let bytes = data.len() * 2;
            let ptr = data.as_ptr() as *const u8;
            unsafe { RegSetValueExW(h, name.as_ptr(), 0, REG_SZ, ptr, bytes as u32) }
        }
        None => unsafe { RegDeleteValueW(h, name.as_ptr()) },
    };
    unsafe { RegCloseKey(h) };
    if rc == ERROR_SUCCESS || (value.is_none() && rc == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Other,
            format!("写注册表失败（Win32 错误码 {}）", rc),
        ))
    }
}

/// 把 `~ WIN8RTM HIGHDPIAWARE` 拆成前缀和标记列表
fn split_layer(v: &str) -> (Vec<String>, Vec<String>) {
    let mut prefix = Vec::new();
    let mut flags = Vec::new();
    for tok in v.split_whitespace() {
        if tok.starts_with('~') || tok.starts_with('$') || tok.starts_with('#') {
            prefix.push(tok.to_string());
        } else {
            flags.push(tok.to_string());
        }
    }
    // 兼容 "~HIGHDPIAWARE" 连写
    if prefix.is_empty() {
        prefix.push("~".to_string());
    }
    (prefix, flags)
}

pub fn dpi_enabled(exe: &Path) -> bool {
    match get_layer(exe) {
        Some(v) => split_layer(&v)
            .1
            .iter()
            .any(|f| f.eq_ignore_ascii_case(DPI_FLAG)),
        None => false,
    }
}

/// 开/关 DPI 标记，返回 `true` 表示这次真的改动了注册表。
pub fn set_dpi(exe: &Path, on: bool) -> io::Result<bool> {
    let cur = get_layer(exe);
    let (mut prefix, mut flags) = match &cur {
        Some(v) => split_layer(v),
        None => (vec!["~".to_string()], Vec::new()),
    };
    let has = flags.iter().any(|f| f.eq_ignore_ascii_case(DPI_FLAG));

    if on {
        if has {
            return Ok(false);
        }
        flags.push(DPI_FLAG.to_string());
    } else {
        if !has {
            return Ok(false);
        }
        flags.retain(|f| !f.eq_ignore_ascii_case(DPI_FLAG));
    }

    if flags.is_empty() {
        // 只剩 "~" 没有意义：整条删掉，恢复"从未设置过"的干净状态
        set_layer(exe, None)?;
    } else {
        if prefix.is_empty() {
            prefix.push("~".to_string());
        }
        let v = format!("{} {}", prefix.join(" "), flags.join(" "));
        set_layer(exe, Some(v.trim()))?;
    }
    Ok(true)
}

/// 一行式状态描述，给界面用
pub fn describe(exe: &Path) -> String {
    match get_layer(exe) {
        None => "未启用（150% 缩放下偶发菜单残影）".to_string(),
        Some(v) => {
            let (_p, flags) = split_layer(&v);
            if flags.iter().any(|f| f.eq_ignore_ascii_case(DPI_FLAG)) {
                format!("已启用 DPI 兼容（{}）", v)
            } else if flags.is_empty() {
                "未启用".to_string()
            } else {
                format!("其它兼容标记：{}", v)
            }
        }
    }
}