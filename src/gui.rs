//! 图形界面：纯 Win32 自绘，无第三方依赖。
//!
//! 窗口事件在这里分派，绘制和布局集中在 view.rs。以 96 DPI 为逻辑尺寸。

mod view;
use view::paint;
use std::ffi::c_void;
use std::path::PathBuf;

use crate::{compat, config, dict, patch, reg};

type Hwnd = isize;
type Hdc = isize;
type Hfont = isize;
type Hbrush = isize;
type Hpen = isize;
type Hicon = isize;
type Hcursor = isize;
type Hinstance = isize;
type Hbitmap = isize;

// ── 常量 ──────────────────────────────────────────────────────────────
const WS_POPUP: u32 = 0x8000_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const CS_HREDRAW: u32 = 0x0002;
const CS_VREDRAW: u32 = 0x0001;
const CS_DROPSHADOW: u32 = 0x0002_0000;

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_KEYDOWN: u32 = 0x0100;
const WM_NCHITTEST: u32 = 0x0084;
const WM_SETCURSOR: u32 = 0x0020;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_NCDESTROY: u32 = 0x0082;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DROPFILES: u32 = 0x0233;
const WM_CHAR: u32 = 0x0102;
const WM_CLOSE: u32 = 0x0010;

const VK_ESCAPE: usize = 0x1B;
const VK_BACK: usize = 0x08;
const VK_RETURN: usize = 0x0D;
const SW_MINIMIZE: i32 = 6;

const DT_LEFT: u32 = 0x0000;
const DT_CENTER: u32 = 0x0001;
const DT_RIGHT: u32 = 0x0002;
const DT_TOP: u32 = 0x0000;
const DT_VCENTER: u32 = 0x0004;
const DT_SINGLELINE: u32 = 0x0020;
const DT_END_ELLIPSIS: u32 = 0x8000;
const DT_WORDBREAK: u32 = 0x0010;
const DT_NOPREFIX: u32 = 0x0800;

const SRCCOPY: u32 = 0x00CC_0020;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: u32 = 1;
const CLEARTYPE_QUALITY: u32 = 5;
const FW_NORMAL: i32 = 400;
const FW_SEMIBOLD: i32 = 600;
const FW_BOLD: i32 = 700;

const IDC_ARROW: usize = 32512;
const IDC_HAND: usize = 32649;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

const GWLP_USERDATA: i32 = -21;
const SW_SHOW: i32 = 5;
const HTCAPTION: usize = 2;
const HTCLIENT: usize = 1;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;

const MB_OK: u32 = 0x0000;
const MB_YESNO: u32 = 0x0004;
const MB_ICONWARNING: u32 = 0x0030;
const MB_ICONQUESTION: u32 = 0x0020;
const MB_DEFBUTTON2: u32 = 0x0100; // 危险操作默认落在"否"上
const IDYES: i32 = 6;

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;

// GDI 使用 COLORREF (0x00BBGGRR)。
const fn rgb(v:u32)->u32 { (v&0xff)<<16 | (v&0xff00) | v>>16 }
const C_BG:u32=rgb(0x10161f);
const C_CARD:u32=rgb(0x19232f);
const C_LINE:u32=rgb(0x2e4052);
const C_TEXT:u32=rgb(0xf3f7fc);
const C_SUB:u32=rgb(0xb0bfd0);
const C_ACCENT:u32=rgb(0x76cfff);
const C_OK:u32=rgb(0x63ddbb);
const C_WARN:u32=rgb(0xffca80);
const C_ERR:u32=rgb(0xff9898);
const C_BTN:u32=rgb(0x29384a);
const C_FIELD:u32=rgb(0x0e1620);

// ── FFI ──────────────────────────────────────────────────────────────
#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wndproc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: Hinstance,
    h_icon: Hicon,
    h_cursor: Hcursor,
    hbr_background: Hbrush,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: Hicon,
}

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
    private: u32,
}

#[repr(C)]
struct PaintStruct {
    hdc: Hdc,
    f_erase: i32,
    rc_paint: Rect,
    f_restore: i32,
    f_inc_update: i32,
    reserved: [u8; 32],
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: isize,
        inst: Hinstance,
        param: *mut c_void,
    ) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: Hwnd) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostQuitMessage(code: i32);
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> Hdc;
    fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
    fn GetClientRect(hwnd: Hwnd, r: *mut Rect) -> i32;
    fn InvalidateRect(hwnd: Hwnd, r: *const Rect, erase: i32) -> i32;
    fn LoadCursorW(inst: Hinstance, name: usize) -> Hcursor;
    fn SetCursor(h: Hcursor) -> Hcursor;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Hinstance;
    fn GetDpiForWindow(hwnd: Hwnd) -> u32;
    fn GetDpiForSystem() -> u32;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
    fn SetCapture(hwnd: Hwnd) -> Hwnd;
    fn ReleaseCapture() -> i32;
    fn SendMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    fn MessageBoxW(hwnd: Hwnd, text: *const u16, caption: *const u16, ty: u32) -> i32;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn GetDC(hwnd: Hwnd) -> Hdc;
    fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
    fn TrackMouseEvent(tme: *mut TrackMouseEventSt) -> i32;
    fn FillRect(hdc: Hdc, r: *const Rect, brush: Hbrush) -> i32;
    fn MessageBoxTimeoutW(hwnd: Hwnd, a: *const u16, b: *const u16, c: u32, d: u16, e: u32) -> i32;
    fn OpenClipboard(h: Hwnd) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(fmt: u32, mem: isize) -> isize;
    fn CloseClipboard() -> i32;
    fn GetWindowRect(hwnd: Hwnd, r: *mut Rect) -> i32;
    fn SetWindowPos(
        hwnd: Hwnd,
        after: Hwnd,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        flags: u32,
    ) -> i32;
    fn SetFocus(hwnd: Hwnd) -> Hwnd;
    fn GetKeyState(key:i32)->i16;
    fn GetClipboardData(fmt:u32)->isize;
    fn PostMessageW(hwnd:Hwnd,msg:u32,w:usize,l:isize)->i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        key: isize,
        sub: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        sam: u32,
        security: *const c_void,
        out: *mut isize,
        disposition: *mut u32,
    ) -> i32;
    fn RegOpenKeyExW(
        key: isize,
        sub: *const u16,
        options: u32,
        sam: u32,
        out: *mut isize,
    ) -> i32;
    fn RegSetValueExW(
        key: isize,
        name: *const u16,
        reserved: u32,
        ty: u32,
        data: *const u8,
        bytes: u32,
    ) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(mem: isize) -> *mut c_void;
    fn GlobalUnlock(mem: isize) -> i32;
    fn GlobalSize(mem:isize)->usize;
    fn GlobalFree(mem:isize)->isize;
    fn GetStdHandle(which:u32)->isize;
    fn GetFileType(h:isize)->u32;
    fn AttachConsole(pid:u32)->i32;
}

#[repr(C)]
struct TrackMouseEventSt {
    cb_size: u32,
    flags: u32,
    hwnd: Hwnd,
    hover_time: u32,
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
    fn CreateCompatibleBitmap(hdc: Hdc, w: i32, h: i32) -> Hbitmap;
    fn SelectObject(hdc: Hdc, obj: isize) -> isize;
    fn DeleteObject(obj: isize) -> i32;
    fn DeleteDC(hdc: Hdc) -> i32;
    fn BitBlt(dst: Hdc, x: i32, y: i32, w: i32, h: i32, src: Hdc, sx: i32, sy: i32, rop: u32) -> i32;
    fn CreateSolidBrush(color: u32) -> Hbrush;
    fn CreatePen(style: u32, width: i32, color: u32) -> Hpen;
    fn RoundRect(hdc: Hdc, l: i32, t: i32, r: i32, b: i32, cw: i32, ch: i32) -> i32;
    fn Rectangle(hdc: Hdc, l: i32, t: i32, r: i32, b: i32) -> i32;
    fn Ellipse(hdc: Hdc, l: i32, t: i32, r: i32, b: i32) -> i32;
    fn SetTextColor(hdc: Hdc, color: u32) -> u32;
    fn SetBkMode(hdc: Hdc, mode: i32) -> i32;
    fn CreateFontW(
        h: i32,
        w: i32,
        esc: i32,
        ori: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out_prec: u32,
        clip_prec: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> Hfont;
    fn DrawTextW(hdc: Hdc, text: *const u16, len: i32, r: *mut Rect, flags: u32) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: Hwnd, attr: u32, value: *const c_void, size: u32) -> i32;
}

#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: Hwnd,
    h_instance: isize,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: isize,
    lp_template_name: *const u16,
    pv_reserved: isize,
    dw_reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn DragAcceptFiles(hwnd: Hwnd, accept: i32);
    fn DragQueryFileW(hdrop: isize, index: u32, buf: *mut u16, cch: u32) -> u32;
    fn DragFinish(hdrop: isize);
}

#[link(name = "kernel32")]
extern "system" {
    fn AllocConsole() -> i32;
    fn GetConsoleWindow() -> Hwnd;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        sa: *const c_void,
        disposition: u32,
        flags: u32,
        template: isize,
    ) -> isize;
    fn SetStdHandle(which: u32, handle: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 排错用：设 KEILCN_LOG=1 时把关键事件写进 %TEMP%\keilzh-gui.log
fn logf(s: &str) {
    if std::env::var("KEILCN_LOG").is_err() {
        return;
    }
    use std::io::Write;
    let p = std::env::temp_dir().join("keilzh-gui.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{}", s);
    }
}

// ── 逻辑尺寸 ──────────────────────────────────────────────────────────
const W: i32 = 560;
const H: i32 = 528; // 主页高度
const H_SET: i32 = H; // 设置页高度
const PAD: i32 = 24;
const BTN_H: i32 = 46;
const BTN_GAP: i32 = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Apply,
    Revert,
    DpiOn,
    DpiOff,
    McpCopy,
    McpHelp,
    McpServer,
    Settings,
    Back,
    ToggleAutostart,
    ToggleMinimize,
    ToggleMcp,
    ToggleTelemetry,
    EditPort,
    EditEndpoint,
    SaveCfg,
    ResetCfg,
    OpenCfg,
    Pick,
    Minimize,
    Close,
}

/// 按钮形态：普通 / 主色 / 开关 / 输入框
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Normal,
    Link,
    Primary,
    Switch,
    Field,
}

struct Btn {
    r: (i32, i32, i32, i32), // l,t,r,b（逻辑坐标）
    label: String,
    action: Action,
    kind: Kind,
    enabled: bool,
}

struct App {
    target: PathBuf,
    title: String,
    d: dict::Dict,
    state: patch::FileState,
    dpi_on: bool,
    running: bool,
    outdated: bool,
    msg: String,
    msg_kind: u8, // 0 普通 1 成功 2 警告 3 失败
    hover: Option<Action>,
    press: Option<Action>,
    buttons: Vec<Btn>,
    dpi: u32,
    page: u8, // 0 主页 1 设置
    cfg: config::Config,
    cfg_path: PathBuf,
    /// 正在编辑的字段
    edit: Option<Action>,
    edit_buf: String,
    /// 由本工具拉起的 MCP HTTP 服务
    server: Option<crate::httpsrv::Server>,
    pending: config::Config,
    focus: Option<Action>,
    select_all: bool,
    reset: bool,
    f_title: Hfont,
    f_status: Hfont,
    f_body: Hfont,
    f_small: Hfont,
}

impl App {
    fn scale(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }

    /// 物理像素 → 逻辑坐标（96 DPI 基准）。注意不能写成 v / scale(1)：
    /// scale(1) 在 150% 下是整数除法得 1，会把点击坐标整体错位。
    fn unscale(&self, v: i32) -> i32 {
        v * 96 / self.dpi as i32
    }

    /// 从鼠标消息的 lParam 取逻辑坐标
    fn mouse(&self, l: isize) -> (i32, i32) {
        let x = ((l & 0xFFFF) as i16) as i32;
        let y = (((l >> 16) & 0xFFFF) as i16) as i32;
        (self.unscale(x), self.unscale(y))
    }

    fn refresh(&mut self) {
        self.state = patch::state_of(&self.target);
        self.dpi_on = compat::dpi_enabled(&self.target);
        self.running = is_running(&self.target);
        // 判断"译文过期"：拿一条只有新字典才会写进去的对话框文字当探针。
        // 注意 has_text 只查 UTF-16LE（菜单/对话框就是这个编码），所以探针要选对话框里的串。
        self.outdated = self.state == patch::FileState::Patched
            && !patch::has_text(&self.target, "从当前目标复制全部设置");
        self.layout();
    }

    fn hit(&self, x:i32, y:i32) -> Option<Action> {
        self.buttons.iter().find(|b| b.enabled && x>=b.r.0 && x<b.r.2 && y>=b.r.1 && y<b.r.3)
            .map(|b|b.action)
    }

    fn feedback(&mut self, kind:u8, text:impl Into<String>){
        self.msg_kind=kind;
        self.msg=text.into();
    }

    fn focus_next(&mut self, backwards:bool){
        let choices:Vec<_>=self.buttons.iter().filter(|b|b.enabled).map(|b|b.action).collect();
        if choices.is_empty() {return;}
        let current=choices.iter().position(|a|Some(*a)==self.focus);
        let next=match current {
            Some(i) if backwards => (i+choices.len()-1)%choices.len(),
            Some(i) => (i+1)%choices.len(),
            None if backwards => choices.len()-1,
            None => 0,
        };
        self.focus=Some(choices[next]);
    }

    fn insert(&mut self, text:&str){
        if self.select_all { self.edit_buf.clear(); self.select_all=false; }
        let limit=if self.edit==Some(Action::EditPort){5}else{256};
        let count=self.edit_buf.chars().count();
        if count+text.chars().count()>limit || text.chars().any(|c|c.is_control()) ||
            (self.edit==Some(Action::EditPort) && !text.chars().all(|c|c.is_ascii_digit())){
            self.feedback(3,"输入无效。端口为 1 到 65535，地址最长为 256 个字符。");
            return;
        }
        self.edit_buf.push_str(text);
        self.msg.clear();
    }
}

fn exe_name(target: &std::path::Path) -> String {
    target
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "目标".to_string())
}

fn is_running(target: &std::path::Path) -> bool {
    use std::os::windows::process::CommandExt;
    let exe = exe_name(target);
    if exe.is_empty() {
        return false;
    }
    std::process::Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {}", exe), "/NH"])
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout).to_lowercase();
            s.contains(&exe.to_lowercase())
        })
        .unwrap_or(false)
}

fn mb_text(n: u64) -> String {
    format!("{:.1} MB", n as f64 / 1048576.0)
}

/// 让用户自己挑一个 exe（GetOpenFileNameW，comdlg32，不引入额外依赖）
unsafe fn pick_exe(hwnd: Hwnd) -> Option<PathBuf> {
    let filter: Vec<u16> = "可执行文件 (*.exe)\0*.exe\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = wide("选择要汉化的程序");
    let mut buf = vec![0u16; 1024];
    let mut ofn: OpenFileNameW = std::mem::zeroed();
    ofn.l_struct_size = std::mem::size_of::<OpenFileNameW>() as u32;
    ofn.hwnd_owner = hwnd;
    ofn.lpstr_filter = filter.as_ptr();
    ofn.lpstr_file = buf.as_mut_ptr();
    ofn.n_max_file = buf.len() as u32;
    ofn.lpstr_title = title.as_ptr();
    ofn.flags = 0x0000_0008 | 0x0000_1000 | 0x0000_0800 | 0x0000_0004 | 0x0008_0000; // 必须存在 + 路径有效 + 只读 + Explorer
    if GetOpenFileNameW(&mut ofn) == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]);
    let p = PathBuf::from(s);
    p.is_file().then_some(p)
}

/// 把一段文本塞进 Windows 剪贴板（CF_UNICODETEXT + GMEM_MOVEABLE）
unsafe fn set_clipboard(hwnd:Hwnd,text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    if OpenClipboard(hwnd) == 0 {
        return false;
    }
    let ok = (|| -> bool {
        if EmptyClipboard() == 0 {
            return false;
        }
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        utf16.push(0);
        let h = GlobalAlloc(GMEM_MOVEABLE, utf16.len() * 2);
        if h == 0 {
            return false;
        }
        let p = GlobalLock(h) as *mut u16;
        if p.is_null() {
            GlobalFree(h);
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), p, utf16.len());
        GlobalUnlock(h);
        if SetClipboardData(CF_UNICODETEXT,h)==0 {GlobalFree(h);return false;}
        true
    })();
    CloseClipboard();
    ok
}

/// 窗口标题：UV4.exe 就写 Keil，其余程序用文件名，避免通用工具写成死标题
fn product_title(target: &std::path::Path) -> String {
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if stem.eq_ignore_ascii_case("uv4") {
        "Keil5 Toolbox".to_string()
    } else if stem.is_empty() {
        "界面汉化".to_string()
    } else {
        format!("{} · 界面汉化", stem)
    }
}

// ── 绘制helper ────────────────────────────────────────────────────────
unsafe fn fill_round(hdc: Hdc, l: i32, t: i32, r: i32, b: i32, radius: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let pen = CreatePen(0, 1, color);
    let ob = SelectObject(hdc, brush);
    let op = SelectObject(hdc, pen);
    RoundRect(hdc, l, t, r, b, radius * 2, radius * 2);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn clipboard_text(hwnd:Hwnd)->Option<String>{
    if OpenClipboard(hwnd)==0 {return None;}
    let result=(||{
        let h=GetClipboardData(13);
        if h==0{return None;}
        let size=GlobalSize(h)/2;
        let p=GlobalLock(h) as *const u16;
        if p.is_null(){return None;}
        let units=std::slice::from_raw_parts(p,size.min(258));
        let s=units.iter().position(|&u|u==0).and_then(|n|String::from_utf16(&units[..n]).ok());
        GlobalUnlock(h);
        s
    })();
    CloseClipboard();
    result
}

unsafe fn draw_text(
    hdc: Hdc,
    s: &str,
    r: (i32, i32, i32, i32),
    color: u32,
    font: Hfont,
    flags: u32,
) {
    let u = s.encode_utf16().collect::<Vec<u16>>();
    let mut rc = Rect {
        left: r.0,
        top: r.1,
        right: r.2,
        bottom: r.3,
    };
    let old = SelectObject(hdc, font);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT);
    DrawTextW(hdc, u.as_ptr(), u.len() as i32, &mut rc, flags);
    SelectObject(hdc, old);
}

unsafe fn dot(hdc: Hdc, cx: i32, cy: i32, r: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let pen = CreatePen(0, 1, color);
    let ob = SelectObject(hdc, brush);
    let op = SelectObject(hdc, pen);
    Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(brush);
    DeleteObject(pen);
}

unsafe fn line(hdc: Hdc, x1: i32, y1: i32, x2: i32, y2: i32, color: u32) {
    let pen = CreatePen(0, 1, color);
    let old = SelectObject(hdc, pen);
    // 用 FillRect 画 1px 横线更稳
    if y1 == y2 {
        let r = Rect {
            left: x1,
            top: y1,
            right: x2,
            bottom: y2 + 1,
        };
        let brush = CreateSolidBrush(color);
        FillRect(hdc, &r, brush);
        DeleteObject(brush);
    }
    SelectObject(hdc, old);
    DeleteObject(pen);
}

// ── 窗口过程 ──────────────────────────────────────────────────────────
unsafe extern "system" fn wndproc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;

    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = std::mem::zeroed::<PaintStruct>();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !app_ptr.is_null() {
                paint(hwnd, hdc, &*app_ptr);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEMOVE => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                let (x, y) = app.mouse(l);
                let h = app.hit(x, y);
                if h != app.hover {
                    app.hover = h;
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                // 让 Windows 发一次 WM_MOUSELEAVE，鼠标移出时清掉 hover
                let mut tme = TrackMouseEventSt {
                    cb_size: std::mem::size_of::<TrackMouseEventSt>() as u32,
                    flags: 0x0000_0002,
                    hwnd,
                    hover_time: 0,
                };
                TrackMouseEvent(&mut tme);
                // 手型光标
                let cur = if h.is_some() { IDC_HAND } else { IDC_ARROW };
                SetCursor(LoadCursorW(0, cur));
            }
            0
        }
        WM_MOUSELEAVE => {
            if !app_ptr.is_null() {
                (*app_ptr).hover = None;
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_DROPFILES => {
            // 把 exe 直接拖到窗口上也能换目标
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                let h=w as isize;
                let count=DragQueryFileW(h,0,std::ptr::null_mut(),0);
                let mut buf=vec![0u16;count as usize+1];
                let n=DragQueryFileW(h,0,buf.as_mut_ptr(),count+1);
                DragFinish(h);
                if n>0 && app.page==0 {
                    choose_target(hwnd,app,PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])));
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                let (x, y) = app.mouse(l);
                logf(&format!("DOWN l={} -> {},{}, dpi={}", l, x, y, app.dpi));
                app.focus=None;
                let drag=y<56 && app.hit(x,y).is_none();
                if drag {
                    // 标题栏拖动
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, 0);
                    return 0;
                }
                app.press = app.hit(x, y);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                let (x, y) = app.mouse(l);
                let up = app.hit(x, y);
                let pressed = app.press;
                logf(&format!("UP {},{}, hit={:?}, press={:?}", x, y, up, pressed));
                app.press = None;
                if let (Some(a), Some(b)) = (up, pressed) {
                    if a == b {
                        do_action(hwnd, app, a);
                    }
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_KEYDOWN if !app_ptr.is_null() => {
            let app=&mut *app_ptr;
            let ctrl=GetKeyState(0x11)<0;
            if app.edit.is_some() {
                match w {
                    0x41 if ctrl => app.select_all=true,
                    0x56 if ctrl => match clipboard_text(hwnd){
                        Some(t)=>app.insert(t.trim()),
                        None=>app.feedback(3,"剪贴板中没有可用文本。"),
                    },
                    VK_BACK => {
                        if app.select_all { app.edit_buf.clear();app.select_all=false; }
                        else {app.edit_buf.pop();}
                    }
                    VK_RETURN => {commit_edit(app);}
                    VK_ESCAPE => {app.edit=None; app.msg.clear();}
                    9 if commit_edit(app) => app.focus_next(GetKeyState(0x10)<0),
                    _=>{}
                }
            } else {
                match w {
                    9=>app.focus_next(GetKeyState(0x10)<0),
                    VK_RETURN | 32 if l & (1<<30)==0 => if let Some(a)=app.focus {
                        if app.buttons.iter().any(|b|b.enabled && b.action==a) {do_action(hwnd,app,a);}
                    },
                    VK_ESCAPE if app.page==1=>do_action(hwnd,app,Action::Back),
                    VK_ESCAPE=>{ PostMessageW(hwnd,WM_CLOSE,0,0); }
                    _=>{}
                }
            }
            InvalidateRect(hwnd,std::ptr::null(),0);
            0
        }
        WM_CHAR if !app_ptr.is_null() => {
            let app=&mut *app_ptr;
            if app.edit.is_some(){
                if let Some(ch)=char::from_u32(w as u32).filter(|c| !c.is_control()) {
                    app.insert(&ch.to_string());
                    InvalidateRect(hwnd,std::ptr::null(),0);
                }
            }
            0
        }
        WM_CLOSE => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                if app.cfg.minimize_to_tray && GetKeyState(0x10)>=0 {
                    ShowWindow(hwnd, SW_MINIMIZE);
                    return 0;
                }
            }
            DestroyWindow(hwnd);
            0
        }
        WM_DPICHANGED => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                app.dpi = (w & 0xFFFF) as u32;
                rebuild_fonts(app);
                app.layout();
                if l!=0 {
                    let rc=&*(l as *const Rect);
                    SetWindowPos(hwnd,0,rc.left,rc.top,app.scale(W),app.scale(H),0x0014);
                }
                InvalidateRect(hwnd, std::ptr::null(), 1);
            }
            0
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(0, IDC_ARROW));
            1
        }
        WM_GETMINMAXINFO => {
            // 禁止最大化/改变大小之外的意外行为，交给默认
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_NCDESTROY => {
            if !app_ptr.is_null() {
                let mut app = Box::from_raw(app_ptr);
                app.server.take();
                for f in [app.f_title, app.f_status, app.f_body, app.f_small] {
                    if f != 0 {
                        DeleteObject(f);
                    }
                }
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

fn rebuild_fonts(app: &mut App) {
    unsafe {
        for f in [app.f_title, app.f_status, app.f_body, app.f_small] {
            if f != 0 {
                DeleteObject(f);
            }
        }
        let dpi = app.dpi as i32;
        let face = wide("Microsoft YaHei UI");
        // 闭包只捕获 dpi / face 的拷贝，不借用 app，后面才能给字段赋值
        let mk = |px: i32, weight: i32| {
            CreateFontW(
                -(px * dpi / 96),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                face.as_ptr(),
            )
        };
        let (t, st, b, sm) = (
            mk(15, FW_BOLD),
            mk(21, FW_BOLD),
            mk(14, FW_NORMAL),
            mk(12, FW_NORMAL),
        );
        app.f_title = t;
        app.f_status = st;
        app.f_body = b;
        app.f_small = sm;
    }
}

unsafe fn choose_target(hwnd:Hwnd,app:&mut App,path:PathBuf){
    if !path.is_file() || !path.extension().is_some_and(|e|e.eq_ignore_ascii_case("exe")){
        app.feedback(3,"请选择存在的 .exe 文件。");
        return;
    }
    app.target=path;
    app.title=product_title(&app.target);
    SetWindowTextW(hwnd,wide(&app.title).as_ptr());
    app.cfg.uv4=app.target.display().to_string();
    app.refresh();
    match app.cfg.save(){
        Ok(p)=>{app.cfg_path=p;app.feedback(1,"已切换目标程序。");},
        Err(e)=>app.feedback(3,format!("仅本次切换目标，未能保存路径。{e}")),
    }
}

unsafe fn do_action(hwnd: Hwnd, app: &mut App, action: Action) {
    if !matches!(action,Action::Back|Action::ResetCfg|Action::Close|Action::Minimize)
        && !commit_edit(app){return;}
    match action {
        Action::Close => {PostMessageW(hwnd,WM_CLOSE,0,0);}
        Action::Minimize => {ShowWindow(hwnd,SW_MINIMIZE);}
        Action::Pick => if let Some(p)=pick_exe(hwnd){choose_target(hwnd,app,p);},
        Action::Apply => {
            // 防呆：没有备份但已经是中文
            if app.state == patch::FileState::NoBackup && patch::looks_localized(&app.target) {
                let t = wide("这个 exe 看起来已经是中文界面，但没有找到原版备份。\n\n继续会把「当前中文版」当成原版备份，以后还原只能回到中文版。仍然继续？");
                let c = wide("需要确认");
                if MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
                    app.msg = "已取消，未做任何修改。".into();
                    app.msg_kind = 2;
                    return;
                }
            }
            app.msg = "正在汉化，请稍等…".into();
            app.msg_kind = 0;
            InvalidateRect(hwnd, std::ptr::null(), 0);
            UpdateWindow(hwnd);
            match patch::apply(&app.target, &app.d, false, false, true, false, false, false, &[], &[]) {
                Ok((patch::ApplyOutcome::Patched { hits, .. }, _plan, stats)) => {
                    crate::telemetry::send(&app.cfg,hits,stats.menu_ok as usize,stats.dlg_ok as usize);
                    let cache=if crate::is_uv4(&app.target){ reg::suspend().err() }else{None};
                    app.msg = format!(
                        "完成：替换 {} 条界面文字（菜单 {}/{} · 对话框 {}/{} · 字符串 {}/{}）。\
                         \n快捷方式不用改，打开就是中文。",
                        hits,
                        stats.menu_ok,
                        stats.menu_ok + stats.menu_bad,
                        stats.dlg_ok,
                        stats.dlg_ok + stats.dlg_bad,
                        stats.str_ok,
                        stats.str_ok + stats.str_bad
                    );
                    app.msg_kind = 1;
                    if let Some(e)=cache{app.feedback(2,format!("已汉化。菜单缓存未能挂起。{e}"));}
                }
                Ok((patch::ApplyOutcome::Refused(m), _, _)) => {
                    app.msg = format!("已拒绝执行：{}", m);
                    app.msg_kind = 3;
                }
                Err(e) => {
                    app.msg = format!("出错：{}", e);
                    app.msg_kind = 3;
                }
            }
            app.refresh();
        }
        Action::Revert => {
            let t = wide("确认还原为英文原版？\n\n将核验目标程序旁的备份并恢复，当前的中文界面会被覆盖。");
            let c = wide("还原确认");
            if MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES {
                return;
            }
            app.msg = "正在还原…".into();
            app.msg_kind = 0;
            InvalidateRect(hwnd, std::ptr::null(), 0);
            UpdateWindow(hwnd);
            match patch::revert(&app.target) {
                Ok(s) => {
                    app.feedback(1,s);
                    if crate::is_uv4(&app.target) {
                        if let Err(e)=reg::restore(){app.feedback(2,format!("已恢复原文件。菜单缓存未能还原。{e}"));}
                    }
                }
                Err(e) => {
                    app.msg = format!("出错：{}", e);
                    app.msg_kind = 3;
                }
            }
            app.refresh();
        }
        Action::McpCopy => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("Keil5Toolbox.exe"));
            let cfg = crate::mcp::client_config(&exe);
            if set_clipboard(hwnd,&cfg) {
                app.msg = format!(
                    "已复制 MCP 配置到剪贴板（{} 个工具）。粘到客户端的 mcpServers 里，重启客户端即可让 AI 直接编译工程。\n程序：{}",
                    crate::mcp::TOOLS.len(),
                    exe.display()
                );
                app.msg_kind = 1;
            } else {
                app.msg = format!("剪贴板打不开，配置直接给你：\n{}", cfg);
                app.msg_kind = 2;
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::McpHelp => {
            let body = wide(
                "AI 自动化接入（MCP）\n\n\
                 这个 exe 本体就是一个 MCP 服务，内置 20 个工具：\n\
                 编译 / 全量重编 / 清理 / 解析错误 / 解释错误码 /\n\
                 读源码 / 改源码（自动备份）/ 搜源码 / 烧录 / 无头调试 /\n\
                 打开工程 / 读日志 / 找工程 / 解析工程 / 环境自检 /\n\
                 工程结构分类 / Flash-RAM 分区 / 模块依赖 / map 占用 / 编译审查\n\n\
                 三步接入：\n\
                 1）点「复制 AI 接入配置」\n\
                 2）粘到 MCP 客户端（Claude Desktop、Cline、DeepSeek Harness 等）的 mcpServers 里\n\
                 3）重启客户端，AI 就能改代码→编译→读错误→再改→烧录\n\n\
                 手动启动服务：本程序 mcp\n\
                 默认工程可用环境变量 KEIL_PROJECT 指定。",
            );
            let cap = wide("AI 自动化接入");
            MessageBoxW(hwnd, body.as_ptr(), cap.as_ptr(), 0x0000_0040);
        }
        Action::McpServer => {
            if app.server.take().is_some() {
                app.feedback(0,"已停止本窗口启动的 MCP 服务。");
            } else {start_mcp(app);}
            app.layout();
        }
        Action::Settings | Action::Back => {
            app.page=if action==Action::Settings{1}else{0};
            app.pending=app.cfg.clone();
            app.reset=false;
            app.edit=None;
            app.msg.clear();
            app.layout();
        }
        Action::ToggleAutostart | Action::ToggleMinimize | Action::ToggleMcp | Action::ToggleTelemetry => {
            let c=&mut app.pending;
            match action {
                Action::ToggleAutostart=>c.autostart=!c.autostart,
                Action::ToggleMinimize=>c.minimize_to_tray=!c.minimize_to_tray,
                Action::ToggleMcp=>c.mcp_enabled=!c.mcp_enabled,
                _=>c.telemetry_enabled=!c.telemetry_enabled,
            }
            app.feedback(0,"点击「保存设置」后生效，返回将放弃未保存的修改。");
        }
        Action::EditPort | Action::EditEndpoint => {
            app.edit=Some(action);
            app.focus=Some(action);
            app.edit_buf=if action==Action::EditPort{app.pending.mcp_port.to_string()}else{app.pending.telemetry_endpoint.clone()};
            app.select_all=true;
            app.feedback(0,"输入或粘贴新值，Enter 确认，Esc 取消本次输入。");
            SetFocus(hwnd);
        }
        Action::SaveCfg => match save_settings(app){
            Ok(())=>app.feedback(1,"设置已保存。"),
            Err(e)=>app.feedback(3,e),
        },
        Action::ResetCfg => {
            app.edit=None;
            app.pending=config::Config::default();
            app.reset=true;
            app.feedback(2,"保存后恢复默认设置并停止本窗口的服务。返回可取消。");
        }
        Action::OpenCfg => {
            let dir = app
                .cfg_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData\Keil5Toolbox"));
            if let Err(e)=std::fs::create_dir_all(&dir).and_then(|_|std::process::Command::new("explorer.exe").arg(&dir).spawn()){
                app.feedback(3,format!("无法打开目录。{e}"));
            }
        }
        Action::DpiOn | Action::DpiOff => {
            let on = action == Action::DpiOn;
            match compat::set_dpi(&app.target, on) {
                Ok(true) => {
                    app.msg = if on {
                        "已开启 DPI 兼容，重启 µVision 生效。界面按 100% 显示会小一圈，但菜单不再有残影。".into()
                    } else {
                        "已关闭 DPI 兼容，恢复系统缩放，重启 µVision 生效。".into()
                    };
                    app.msg_kind = 1;
                }
                Ok(false) => {
                    app.msg = "当前已经是这个状态，无需改动。".into();
                    app.msg_kind = 0;
                }
                Err(e) => {
                    app.msg = format!("改注册表失败：{}", e);
                    app.msg_kind = 3;
                }
            }
            app.refresh();
        }
    }
}

// ── 入口 ──────────────────────────────────────────────────────────────
pub fn run(target: PathBuf, d: dict::Dict, explicit:bool) -> i32 {
    unsafe {
        // Per-Monitor V2：150% 缩放下按物理像素绘制，不糊
        let _ = SetProcessDpiAwarenessContext(-4isize);

        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide("KeilZhMainWnd");
        let wc = WndClassExW {
            cb_size: std::mem::size_of::<WndClassExW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfn_wndproc: Some(wndproc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: 0,
            h_cursor: LoadCursorW(0, IDC_ARROW),
            hbr_background: 0,
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class.as_ptr(),
            h_icon_sm: 0,
        };
        RegisterClassExW(&wc);

        let dpi = {
            let d = GetDpiForSystem();
            if d == 0 {
                96
            } else {
                d
            }
        };
        let scale = |v: i32| v * dpi as i32 / 96;
        let (ww, wh) = (scale(W), scale(H));
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (x, y) = ((sw - ww) / 2, (sh - wh) / 2);

        let title_text = product_title(&target);
        let title = wide(&title_text);
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            ww,
            wh,
            0,
            0,
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd == 0 {
            return 1;
        }

        // Win11 圆角
        let pref: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const i32 as *const c_void,
            4,
        );

        let mut app = App {
            target,
            title: title_text,
            d,
            state: patch::FileState::Missing,
            dpi_on: false,
            running: false,
            outdated: false,
            msg: String::new(),
            msg_kind: 0,
            hover: None,
            press: None,
            buttons: Vec::new(),
            dpi,
            page: 0,
            cfg: config::Config::default(),
            cfg_path: config::Config::path(),
            edit: None,
            edit_buf: String::new(),
            server:None,
            pending:Default::default(),
            reset:false,
            focus:None,
            select_all:false,
            f_title: 0,
            f_status: 0,
            f_body: 0,
            f_small: 0,
        };
        // 上次明确选过的目标优先于自动探测
        app.cfg = config::Config::load();
        if !explicit && !app.cfg.uv4.is_empty() {
            let p = PathBuf::from(&app.cfg.uv4);
            if p.is_file() {
                app.target = p;
                app.title = product_title(&app.target);
                let t = wide(&app.title);
                SetWindowTextW(hwnd, t.as_ptr());
            }
        }
        rebuild_fonts(&mut app);
        app.refresh();
        if app.cfg.mcp_enabled {
            start_mcp(&mut app);
            app.layout();
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(app)) as isize);
        DragAcceptFiles(hwnd, 1);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut msg = std::mem::zeroed::<Msg>();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        0
    }
}

// ── 设置页用的小工具 ──────────────────────────────────────────────────

/// 把输入框内容写回配置
fn parse_port(value:&str)->Option<u16>{
    if !value.bytes().all(|b|b.is_ascii_digit()){return None;}
    value.parse::<u16>().ok().filter(|n|*n>0)
}

fn commit_edit(app:&mut App)->bool {
    let Some(a)=app.edit else {return true;};
    let value=app.edit_buf.trim();
    if a==Action::EditPort {
        let Some(port)=parse_port(value) else{
            app.feedback(3,"端口应为 1 到 65535 之间的整数。");
            app.select_all=true;
            return false;
        };
        app.pending.mcp_port=port;
    } else {
        if !value.is_empty() && !crate::telemetry::valid_endpoint(value) {
            app.feedback(3,"请输入有效的 HTTPS 地址，或留空。");
            app.select_all=true;
            return false;
        }
        app.pending.telemetry_endpoint=value.into();
    }
    app.edit=None;
    app.feedback(0,"点击「保存设置」后生效，返回将放弃未保存的修改。");
    true
}

fn save_settings(app:&mut App)->Result<(),String>{
    let next=&app.pending;
    if !next.telemetry_endpoint.is_empty() && !crate::telemetry::valid_endpoint(&next.telemetry_endpoint){
        return Err("统计地址需为 HTTPS 链接，留空则不上报。".into());
    }
    let want=if app.reset || next.mcp_enabled!=app.cfg.mcp_enabled {next.mcp_enabled}
        else {app.server.is_some() || next.mcp_enabled};
    // 先占用新端口。端口不可用时，原监听和配置均不受影响。
    let staged=if want && app.server.as_ref().map(|s|s.port())!=Some(next.mcp_port) {
        Some(crate::httpsrv::start(next.mcp_port).map_err(|e|format!("端口 {} 不可用，未保存。{e}",next.mcp_port))?)
    }else{None};
    let changed=app.cfg.autostart!=next.autostart;
    if changed {set_autostart(next.autostart).map_err(|e|format!("无法修改登录启动项。{e}"))?;}
    match next.save(){
        Ok(path)=>app.cfg_path=path,
        Err(e)=>{
            if changed && set_autostart(app.cfg.autostart).is_err(){
                return Err(format!("保存失败，登录启动项还原失败。{e}"));
            }
            return Err(format!("保存失败。{e}"));
        }
    }
    if !want || staged.is_some() {app.server=staged;}
    app.cfg=next.clone();
    app.reset=false;
    app.layout();
    Ok(())
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Keil5Toolbox";
const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;

fn set_autostart(on: bool) -> std::io::Result<()> {
    unsafe {
        let sub: Vec<u16> = RUN_KEY.encode_utf16().chain(std::iter::once(0)).collect();
        let name: Vec<u16> = RUN_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        if !on {
            let mut key: isize = 0;
            let open=RegOpenKeyExW(HKEY_CURRENT_USER,sub.as_ptr(),0,0x0002,&mut key);
            let rc=if open==0{
                let result=RegDeleteValueW(key,name.as_ptr());
                RegCloseKey(key);
                result
            }else{open};
            return if rc==0 || rc==2 { Ok(()) }else{Err(std::io::Error::from_raw_os_error(rc))};
        }
        let mut key: isize = 0;
        let mut disp: u32 = 0;
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            0x0002,
            std::ptr::null_mut(),
            &mut key,
            &mut disp,
        );
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc));
        }
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("Keil5Toolbox.exe"));
        let val: Vec<u16> = format!("\"{}\"", exe.display())
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let rc = RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            1, // REG_SZ
            val.as_ptr() as *const u8,
            (val.len() * 2) as u32,
        );
        RegCloseKey(key);
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc));
        }
        Ok(())
    }
}

fn start_mcp(app:&mut App){
    match crate::httpsrv::start(app.cfg.mcp_port) {
        Ok(server)=>{
            app.feedback(1,format!("本机 MCP 服务已启动。客户端地址 http://127.0.0.1:{}/mcp",server.port()));
            app.server=Some(server);
        },
        Err(e)=>app.feedback(3,format!("无法监听端口 {}。请检查端口占用或在设置中更改端口。{e}",app.cfg.mcp_port)),
    }
}

#[cfg(test)]
mod tests{
    #[test] fn valid_ports(){
        for bad in ["","0","65536","-1","+1","a"," 80"]{ assert!(super::parse_port(bad).is_none()); }
        assert_eq!(super::parse_port("65535"),Some(65535));
        assert_eq!(super::parse_port("1"),Some(1));
    }
}

/// 命令行模式：控制台子系统被去掉后，需要自己挂一个控制台才能看到输出
pub fn attach_console() {
    unsafe {
        // 保留 PowerShell、CI、MCP 父进程提供的文件或管道。
        if [-11i32,-12].iter().any(|&which| matches!(GetFileType(GetStdHandle(which as u32)),1|3)) {return;}
        if GetConsoleWindow()==0 && AttachConsole(u32::MAX)==0 && AllocConsole()==0 {return;}
        {
            let name = wide("CONOUT$");
            let h = CreateFileW(
                name.as_ptr(),
                0x4000_0000 | 0x8000_0000, // GENERIC_READ | GENERIC_WRITE
                0x0000_0002,               // FILE_SHARE_WRITE
                std::ptr::null(),
                3,        // OPEN_EXISTING
                0,
                0,
            );
            if h != -1 && h != 0 {
                SetStdHandle(-11i32 as u32, h);
                SetStdHandle(-12i32 as u32, h);
            }
        }
    }
}