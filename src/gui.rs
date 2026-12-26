//! 图形界面：纯 Win32 自绘，无第三方依赖。
//!
//! 为什么不用现成 UI 框架：交付要求是单文件、无依赖、体积小（现在不到 0.5 MB）。
//! 引入任何 GUI crate 都会把体积翻好几倍，还要处理运行库。这里直接用 user32/gdi32，
//! 一个窗口、一组自绘按钮，够用且完全可控。
//!
//! 视觉上按 96 DPI 设计，运行时按显示器 DPI 整体缩放，所以在 150% 缩放下也不会糊。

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

// 配色（COLORREF = 0x00BBGGRR）
const C_BG: u32 = 0x0019_1B1E; // RGB(30,27,25)
const C_CARD: u32 = 0x0024_2322; // RGB(34,35,36)
const C_LINE: u32 = 0x0033_3230; // RGB(48,50,51)
const C_TEXT: u32 = 0x00F2_EEE8; // RGB(232,238,242)
const C_SUB: u32 = 0x009C_9690; // RGB(144,150,156)
const C_ACCENT: u32 = 0x00F7_9A4C; // RGB(76,154,247)
const C_ACCENT_HOVER: u32 = 0x00FF_B2_6A; // RGB(106,178,255)
const C_OK: u32 = 0x0050_B93F; // RGB(63,185,80)
const C_WARN: u32 = 0x0022_99D2; // RGB(210,153,34)
const C_ERR: u32 = 0x0049_51F8; // RGB(248,81,73)
const C_BTN: u32 = 0x0033_322E; // RGB(46,50,51)
const C_BTN_HOVER: u32 = 0x0040_3E3A; // RGB(58,62,64)
const C_BTN_DOWN: u32 = 0x002A_2926;
const C_SWITCH_OFF: u32 = 0x0045_4842; // 开关关闭态
const C_FIELD: u32 = 0x001E_1D1B; // 输入框底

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
        security: *mut c_void,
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
const H: i32 = 524; // 主页高度
const H_SET: i32 = 656; // 设置页高度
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
    Close,
}

/// 按钮形态：普通 / 主色 / 开关 / 输入框
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Normal,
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
    mcp_child: Option<std::process::Child>,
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

    fn layout(&mut self) {
        if self.page == 1 {
            self.layout_settings();
            return;
        }
        let (x1, x2, w) = (PAD, PAD + 250 + BTN_GAP, 250);
        let y1 = 150;
        let y2 = y1 + BTN_H + BTN_GAP;
        let y3 = y2 + BTN_H + BTN_GAP;
        let y4 = y3 + BTN_H + BTN_GAP;
        let patched = self.state == patch::FileState::Patched;
        let missing = self.state == patch::FileState::Missing;
        self.buttons = vec![
            Btn {
                r: (x1, y1, x1 + w, y1 + BTN_H),
                label: if missing {
                    "选择要汉化的 exe…"
                } else if patched {
                    "重新汉化"
                } else {
                    "开始汉化"
                }
                .to_string(),
                action: if missing { Action::Pick } else { Action::Apply },
                kind: Kind::Primary,
                enabled: true,
            },
            Btn {
                r: (x2, y1, x2 + w, y1 + BTN_H),
                label: "还原英文原版".to_string(),
                action: Action::Revert,
                kind: Kind::Normal,
                enabled: patched,
            },
            Btn {
                r: (x1, y2, x1 + w, y2 + BTN_H),
                label: "开启 DPI 兼容".to_string(),
                action: Action::DpiOn,
                kind: Kind::Normal,
                enabled: !self.dpi_on,
            },
            Btn {
                r: (x2, y2, x2 + w, y2 + BTN_H),
                label: "关闭 DPI 兼容".to_string(),
                action: Action::DpiOff,
                kind: Kind::Normal,
                enabled: self.dpi_on,
            },
            Btn {
                r: (x1, y3, x1 + w, y3 + BTN_H),
                label: "复制 AI 接入配置".to_string(),
                action: Action::McpCopy,
                kind: Kind::Normal,
                enabled: true,
            },
            Btn {
                r: (x2, y3, x2 + w, y3 + BTN_H),
                label: "AI 自动化说明".to_string(),
                action: Action::McpHelp,
                kind: Kind::Normal,
                enabled: true,
            },
            Btn {
                r: (x1, y4, x1 + w, y4 + BTN_H),
                label: "MCP 服务器".to_string(),
                action: Action::McpServer,
                kind: Kind::Normal,
                enabled: true,
            },
            Btn {
                r: (x2, y4, x2 + w, y4 + BTN_H),
                label: "设置".to_string(),
                action: Action::Settings,
                kind: Kind::Normal,
                enabled: true,
            },
        ];
    }

    /// 设置页：开关一律整行可点，输入框点一下就进入编辑
    fn layout_settings(&mut self) {
        let sw = 48; // 开关宽度
        let row = |y: i32| (PAD, y, W - PAD, y + 44);
        let mut v: Vec<Btn> = Vec::new();

        v.push(Btn {
            r: (PAD, 6, PAD + 86, 44),
            label: "← 返回".to_string(),
            action: Action::Back,
            kind: Kind::Normal,
            enabled: true,
        });
        for (i, act) in [
            Action::ToggleAutostart,
            Action::ToggleMinimize,
            Action::ToggleMcp,
            Action::ToggleTelemetry,
        ]
        .into_iter()
        .enumerate()
        {
            let y = 92 + i as i32 * 56;
            v.push(Btn {
                r: (row(y).0, row(y).1, row(y).2, row(y).3),
                label: String::new(),
                action: act,
                kind: Kind::Switch,
                enabled: true,
            });
        }
        v.push(Btn {
            r: (PAD + 108, 320, W - PAD, 366),
            label: String::new(),
            action: Action::EditPort,
            kind: Kind::Field,
            enabled: true,
        });
        v.push(Btn {
            r: (PAD + 108, 380, W - PAD, 426),
            label: String::new(),
            action: Action::EditEndpoint,
            kind: Kind::Field,
            enabled: true,
        });
        v.push(Btn {
            r: (PAD, 516, PAD + 250, 562),
            label: "保存配置".to_string(),
            action: Action::SaveCfg,
            kind: Kind::Primary,
            enabled: true,
        });
        v.push(Btn {
            r: (PAD + 262, 516, PAD + 512, 562),
            label: "恢复默认".to_string(),
            action: Action::ResetCfg,
            kind: Kind::Normal,
            enabled: true,
        });
        v.push(Btn {
            r: (PAD, 570, W - PAD, 616),
            label: "打开配置文件所在目录".to_string(),
            action: Action::OpenCfg,
            kind: Kind::Normal,
            enabled: true,
        });
        self.buttons = v;
    }

    fn hit(&self, x: i32, y: i32) -> Option<Action> {
        // 关闭按钮
        let cb = (W - PAD - 28, 12, W - PAD, 40);
        if x >= cb.0 && x < cb.2 && y >= cb.1 && y < cb.3 {
            return Some(Action::Close);
        }
        // 路径行右侧的"更换"（只在主页）
        if self.page == 0 && x >= W - PAD - 44 && x < W - PAD && y >= 54 && y < 78 {
            return Some(Action::Pick);
        }
        for b in &self.buttons {
            if b.enabled && x >= b.r.0 && x < b.r.2 && y >= b.r.1 && y < b.r.3 {
                return Some(b.action);
            }
        }
        None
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
    ofn.flags = 0x0000_1000 | 0x0000_0800 | 0x0000_0004 | 0x0008_0000; // 必须存在 + 路径有效 + 只读 + Explorer
    if GetOpenFileNameW(&mut ofn) == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]);
    let p = PathBuf::from(s);
    p.is_file().then_some(p)
}

/// 把一段文本塞进 Windows 剪贴板（CF_UNICODETEXT + GMEM_MOVEABLE）
unsafe fn set_clipboard(text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    if OpenClipboard(0 as Hwnd) == 0 {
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
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), p, utf16.len());
        GlobalUnlock(h);
        SetClipboardData(CF_UNICODETEXT, h) != 0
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

unsafe fn stroke_round(hdc: Hdc, l: i32, t: i32, r: i32, b: i32, radius: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let pen = CreatePen(0, 1, color);
    let ob = SelectObject(hdc, brush);
    let op = SelectObject(hdc, pen);
    RoundRect(hdc, l, t, r, b, radius * 2, radius * 2);
    // 用背景色再盖一次内部，做出 1px 描边效果
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(brush);
    DeleteObject(pen);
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

fn status_of(app: &App) -> (u32, String, String) {
    let name = exe_name(&app.target);
    match app.state {
        patch::FileState::Missing => (
            C_ERR,
            "没找到目标程序".to_string(),
            "点下面的按钮手动选一个 exe，或把它拖到本工具图标上".to_string(),
        ),
        patch::FileState::Original => (
            C_WARN,
            "原版 · 未汉化".to_string(),
            "点「开始汉化」，第一次会自动备份原版".to_string(),
        ),
        patch::FileState::NoBackup => (
            C_WARN,
            "未汉化 · 还没有备份".to_string(),
            format!("首次汉化会自动生成 {}.keilcn-bak", name),
        ),
        patch::FileState::Patched if app.outdated => (
            C_WARN,
            "已汉化 · 译文有更新".to_string(),
            "点「重新汉化」刷新成最新译文".to_string(),
        ),
        patch::FileState::Patched => (
            C_OK,
            "已汉化 · 原版已备份".to_string(),
            "快捷方式不用改，随时可还原".to_string(),
        ),
    }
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
                let mut buf = vec![0u16; 1024];
                let n = DragQueryFileW(l as isize, 0, buf.as_mut_ptr(), 1024);
                DragFinish(l as isize);
                if n > 0 {
                    let s = String::from_utf16_lossy(&buf[..n as usize]);
                    let p = PathBuf::from(s);
                    if p.is_file() {
                        app.target = p;
                        app.title = product_title(&app.target);
                        let t = wide(&app.title);
                        SetWindowTextW(hwnd, t.as_ptr());
                        app.msg.clear();
                        app.refresh();
                    }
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
                let drag = if app.page == 0 {
                    y < 52 && x < W - PAD - 32
                } else {
                    y < 2
                };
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
        WM_KEYDOWN => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                if app.edit.is_some() {
                    match w {
                        VK_BACK => {
                            app.edit_buf.pop();
                        }
                        VK_RETURN => {
                            commit_edit(app);
                        }
                        VK_ESCAPE => {
                            app.edit = None;
                            app.edit_buf.clear();
                        }
                        _ => {}
                    }
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    return 0;
                }
                if w == VK_ESCAPE {
                    if app.page == 1 {
                        app.page = 0;
                        app.layout();
                        resize_window(hwnd, H);
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    } else {
                        DestroyWindow(hwnd);
                    }
                }
                return 0;
            }
            if w == VK_ESCAPE {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CHAR => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                if app.edit.is_some() {
                    if let Some(ch) = char::from_u32(w as u32) {
                        if !ch.is_control() && app.edit_buf.chars().count() < 200 {
                            let numeric = app.edit == Some(Action::EditPort);
                            if !numeric || ch.is_ascii_digit() {
                                app.edit_buf.push(ch);
                            }
                        }
                    }
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    return 0;
                }
            }
            0
        }
        WM_CLOSE => {
            if !app_ptr.is_null() {
                let app = &mut *app_ptr;
                if app.cfg.minimize_to_tray {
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
                stop_mcp(&mut app);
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
            mk(15, FW_SEMIBOLD),
            mk(20, FW_BOLD),
            mk(13, FW_NORMAL),
            mk(12, FW_NORMAL),
        );
        app.f_title = t;
        app.f_status = st;
        app.f_body = b;
        app.f_small = sm;
    }
}

unsafe fn paint(hwnd: Hwnd, hdc: Hdc, app: &App) {
    if app.page == 1 {
        paint_settings(hwnd, hdc, app);
        return;
    }
    let mut rc = std::mem::zeroed::<Rect>();
    GetClientRect(hwnd, &mut rc);
    let (cw, ch) = (rc.right, rc.bottom);

    // 双缓冲，避免 hover 时闪烁
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem, bmp);

    let s = |v: i32| app.scale(v);

    // 背景
    let bg = Rect {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    let brush = CreateSolidBrush(C_BG);
    FillRect(mem, &bg, brush);
    DeleteObject(brush);

    // 标题（按目标程序名生成，换成别的 exe 也说得通）
    draw_text(
        mem,
        &app.title,
        (s(PAD), s(8), s(W - PAD - 40), s(44)),
        C_TEXT,
        app.f_title,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    // 版本
    draw_text(
        mem,
        &format!("{} · by humu", crate::VERSION),
        (s(W - PAD - 180), s(8), s(W - PAD - 40), s(44)),
        C_SUB,
        app.f_small,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    // 关闭按钮
    {
        let hover = app.hover == Some(Action::Close);
        if hover {
            fill_round(mem, s(W - PAD - 26), s(13), s(W - PAD), s(39), s(6), C_BTN_HOVER);
        }
        draw_text(
            mem,
            "✕",
            (s(W - PAD - 26), s(10), s(W - PAD), s(42)),
            if hover { C_TEXT } else { C_SUB },
            app.f_body,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // 目标路径（右侧："更换" + 运行中标签）
    draw_text(
        mem,
        &app.target.display().to_string(),
        (s(PAD), s(56), s(W - PAD - 116), s(76)),
        C_SUB,
        app.f_small,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    {
        let hovering = app.hover == Some(Action::Pick);
        draw_text(
            mem,
            "更换",
            (s(W - PAD - 40), s(56), s(W - PAD), s(76)),
            if hovering { C_ACCENT } else { C_SUB },
            app.f_small,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
    if app.running {
        dot(mem, s(W - PAD - 108), s(66), s(3), C_WARN);
        draw_text(
            mem,
            "运行中",
            (s(W - PAD - 100), s(56), s(W - PAD - 46), s(76)),
            C_WARN,
            app.f_small,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // 状态
    let (color, head, sub) = status_of(app);
    dot(mem, s(PAD + 5), s(97), s(5), color);
    draw_text(
        mem,
        &head,
        (s(PAD + 18), s(82), s(W - PAD), s(114)),
        color,
        app.f_status,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_text(
        mem,
        &sub,
        (s(PAD + 18), s(114), s(W - PAD), s(132)),
        C_SUB,
        app.f_small,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    // 按钮
    for b in &app.buttons {
        let (l, t, r, bo) = (s(b.r.0), s(b.r.1), s(b.r.2), s(b.r.3));
        let hovering = app.hover == Some(b.action);
        let pressed = app.press == Some(b.action);
        let bgc = if !b.enabled {
            C_BTN
        } else if pressed {
            C_BTN_DOWN
        } else if b.kind == Kind::Primary {
            if hovering { C_ACCENT_HOVER } else { C_ACCENT }
        } else if hovering {
            C_BTN_HOVER
        } else {
            C_BTN
        };
        fill_round(mem, l, t, r, bo, s(8), bgc);
        let fg = if !b.enabled {
            C_SUB
        } else if b.kind == Kind::Primary {
            0x00_FF_FF_FF
        } else {
            C_TEXT
        };
        draw_text(
            mem,
            &b.label,
            (l, t, r, bo),
            fg,
            app.f_body,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // 分隔线
    line(mem, s(PAD), s(388), s(W - PAD), s(388), C_LINE);

    // DPI 状态行
    let (dc, dt) = if app.dpi_on {
        (C_OK, "DPI 兼容：已开启（界面按 100% 显示，菜单不再有残影）")
    } else {
        (
            C_SUB,
            "DPI 兼容：未开启（高缩放下菜单偶发残影，可点上面的按钮修）",
        )
    };
    dot(mem, s(PAD + 3), s(406), s(3), dc);
    draw_text(
        mem,
        dt,
        (s(PAD + 12), s(394), s(W - PAD), s(418)),
        C_SUB,
        app.f_small,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );

    // 消息区（没消息时放一句常驻说明，别留一块空白）
    let top = 422;
    if app.msg.is_empty() {
        let tip = format!(
            "只替换 {} 本体：桌面、开始菜单、任务栏的快捷方式都不用改，随时可以一键还原。",
            exe_name(&app.target)
        );
        draw_text(
            mem,
            &tip,
            (s(PAD), s(top + 4), s(W - PAD), s(top + 44)),
            C_SUB,
            app.f_small,
            DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
        );
    } else {
        let mc = match app.msg_kind {
            1 => C_OK,
            2 => C_WARN,
            3 => C_ERR,
            _ => C_SUB,
        };
        fill_round(
            mem,
            s(PAD),
            s(top),
            s(W - PAD),
            s(top + 84),
            s(8),
            C_CARD,
        );
        draw_text(
            mem,
            &app.msg,
            (s(PAD + 12), s(top + 8), s(W - PAD - 12), s(top + 80)),
            mc,
            app.f_small,
            DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
        );
    }

    BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem);
}

unsafe fn draw_switch(hdc: Hdc, x: i32, y: i32, on: bool, hover: bool) {
    let bg = if on {
        if hover {
            C_ACCENT_HOVER
        } else {
            C_ACCENT
        }
    } else if hover {
        C_BTN_HOVER
    } else {
        C_SWITCH_OFF
    };
    fill_round(hdc, x, y, x + 48, y + 26, 13, bg);
    let knob = 22;
    let kx = if on { x + 48 - 2 - knob } else { x + 2 };
    fill_round(hdc, kx, y + 2, kx + knob, y + 2 + knob, 11, 0x00FF_FFFF);
}

unsafe fn paint_settings(hwnd: Hwnd, hdc: Hdc, app: &App) {
    let mut rc = std::mem::zeroed::<Rect>();
    GetClientRect(hwnd, &mut rc);
    let (cw, ch) = (rc.right, rc.bottom);

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem, bmp);
    let s = |v: i32| app.scale(v);

    let bg = Rect {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    let brush = CreateSolidBrush(C_BG);
    FillRect(mem, &bg, brush);
    DeleteObject(brush);

    draw_text(
        mem,
        "设置",
        (s(PAD + 96), s(4), s(W - PAD - 200), s(46)),
        C_TEXT,
        app.f_status,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_text(
        mem,
        "Keil5 Toolbox · by humu",
        (s(W - PAD - 240), s(10), s(W - PAD - 40), s(42)),
        C_SUB,
        app.f_small,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    {
        let hover = app.hover == Some(Action::Close);
        if hover {
            fill_round(mem, s(W - PAD - 26), s(13), s(W - PAD), s(39), s(6), C_BTN_HOVER);
        }
        draw_text(
            mem,
            "✕",
            (s(W - PAD - 26), s(10), s(W - PAD), s(42)),
            if hover { C_TEXT } else { C_SUB },
            app.f_body,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    draw_text(
        mem,
        &format!("配置：{}", app.cfg_path.display()),
        (s(PAD), s(50), s(W - PAD - 150), s(72)),
        C_SUB,
        app.f_small,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if app.mcp_child.is_some() {
        dot(mem, s(W - PAD - 116), s(61), s(3), C_OK);
        draw_text(
            mem,
            &format!("MCP 运行中 :{}", app.cfg.mcp_port),
            (s(W - PAD - 108), s(50), s(W - PAD), s(72)),
            C_OK,
            app.f_small,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    let labels = [
        ("开机自启动", "登录 Windows 后自动打开本工具"),
        ("关闭窗口时最小化", "保留在任务栏，不退出程序"),
        ("MCP 服务器随工具启动", "在本机提供 HTTP 接口，供 AI 客户端调用"),
        ("匿名使用统计", "可随时关闭，默认关闭"),
    ];
    for (i, (title, hint)) in labels.iter().enumerate() {
        let y = 92 + i as i32 * 56;
        draw_text(
            mem,
            title,
            (s(PAD + 4), s(y), s(W - PAD - 60), s(y + 26)),
            C_TEXT,
            app.f_body,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        draw_text(
            mem,
            hint,
            (s(PAD + 4), s(y + 24), s(W - PAD - 60), s(y + 44)),
            C_SUB,
            app.f_small,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    draw_text(
        mem,
        "MCP 端口",
        (s(PAD), s(320), s(PAD + 100), s(366)),
        C_SUB,
        app.f_small,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_text(
        mem,
        "统计地址",
        (s(PAD), s(380), s(PAD + 100), s(426)),
        C_SUB,
        app.f_small,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
    );

    draw_text(
        mem,
        "改完端口点「保存配置」；MCP 客户端填 http://127.0.0.1:端口/mcp",
        (s(PAD), s(434), s(W - PAD), s(466)),
        C_SUB,
        app.f_small,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );
    draw_text(
        mem,
        "统计仅上报事件名、版本、CPU 架构与替换条数，不含路径、工程名与机器名；地址留空即不上报。",
        (s(PAD), s(468), s(W - PAD), s(510)),
        C_SUB,
        app.f_small,
        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
    );

    for b in &app.buttons {
        let (l, t, r, bo) = (s(b.r.0), s(b.r.1), s(b.r.2), s(b.r.3));
        let hovering = app.hover == Some(b.action);
        let pressed = app.press == Some(b.action);
        match b.kind {
            Kind::Switch => {
                let on = match b.action {
                    Action::ToggleAutostart => app.cfg.autostart,
                    Action::ToggleMinimize => app.cfg.minimize_to_tray,
                    Action::ToggleMcp => app.cfg.mcp_enabled,
                    _ => app.cfg.telemetry_enabled,
                };
                // 整行可点，但只画右侧那枚开关
                draw_switch(mem, s(W - PAD - 48), s(b.r.1 + 9), on, hovering);
                let _ = (l, t, r, bo, pressed);
            }
            Kind::Field => {
                let editing = app.edit == Some(b.action);
                fill_round(mem, l, t, r, bo, s(8), C_FIELD);
                if editing {
                    stroke_round(mem, l, t, r, bo, s(8), C_ACCENT);
                }
                let text = if editing {
                    if app.edit_buf.is_empty() {
                        if b.action == Action::EditPort {
                            "输入端口，如 8787".to_string()
                        } else {
                            "粘贴统计地址（https://…）".to_string()
                        }
                    } else {
                        format!("{}_", app.edit_buf)
                    }
                } else if b.action == Action::EditPort {
                    format!("{} : {}", app.cfg.mcp_host, app.cfg.mcp_port)
                } else if app.cfg.telemetry_endpoint.is_empty() {
                    "未设置（留空则不上报）".to_string()
                } else {
                    app.cfg.telemetry_endpoint.clone()
                };
                draw_text(
                    mem,
                    &text,
                    (l + s(12), t, r - s(12), bo),
                    if editing && !app.edit_buf.is_empty() {
                        C_TEXT
                    } else {
                        C_SUB
                    },
                    app.f_small,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            _ => {
                let bgc = if !b.enabled {
                    C_BTN
                } else if pressed {
                    C_BTN_DOWN
                } else if b.kind == Kind::Primary {
                    if hovering {
                        C_ACCENT_HOVER
                    } else {
                        C_ACCENT
                    }
                } else if hovering {
                    C_BTN_HOVER
                } else {
                    C_BTN
                };
                fill_round(mem, l, t, r, bo, s(8), bgc);
                let fg = if !b.enabled {
                    C_SUB
                } else if b.kind == Kind::Primary {
                    0x00_FF_FF_FF
                } else {
                    C_TEXT
                };
                draw_text(
                    mem,
                    &b.label,
                    (l, t, r, bo),
                    fg,
                    app.f_body,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
        }
    }

    if !app.msg.is_empty() {
        let mc = match app.msg_kind {
            1 => C_OK,
            2 => C_WARN,
            3 => C_ERR,
            _ => C_SUB,
        };
        draw_text(
            mem,
            &app.msg,
            (s(PAD), s(622), s(W - PAD), s(648)),
            mc,
            app.f_small,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp);
    DeleteDC(mem);
}

unsafe fn do_action(hwnd: Hwnd, app: &mut App, action: Action) {
    match action {
        Action::Close => {
            DestroyWindow(hwnd);
        }
        Action::Pick => {
            if let Some(p) = pick_exe(hwnd) {
                app.target = p;
                app.title = product_title(&app.target);
                app.cfg.uv4 = app.target.display().to_string();
                let _ = app.cfg.save();
                let t = wide(&app.title);
                SetWindowTextW(hwnd, t.as_ptr());
                app.msg.clear();
                app.refresh();
                if app.state == patch::FileState::Original {
                    app.msg = "已选好目标，点「开始汉化」即可（第一次会自动备份原版）。".into();
                    app.msg_kind = 0;
                } else if app.state == patch::FileState::Missing {
                    app.msg = "这个文件读不出来，换一个试试。".into();
                    app.msg_kind = 3;
                }
            }
        }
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
                    let _ = reg::suspend();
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
            let t = wide("确认还原为英文原版？\n\n会从 UV4.exe.keilcn-bak 恢复，当前的中文界面会被覆盖。");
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
                    let _ = reg::restore();
                    app.msg = s;
                    app.msg_kind = 1;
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
            if set_clipboard(&cfg) {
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
            if app.mcp_child.is_some() {
                stop_mcp(app);
                app.msg = "已停止 MCP 服务器。".into();
                app.msg_kind = 0;
            } else {
                match start_mcp(app) {
                    Ok(()) => {
                        app.msg = format!(
                            "MCP 服务器已启动：http://{}:{}/mcp\n\
                             客户端填这个地址即可；端口在「设置」里改。",
                            app.cfg.mcp_host, app.cfg.mcp_port
                        );
                        app.msg_kind = 1;
                    }
                    Err(e) => {
                        app.msg = format!("MCP 服务器启动失败：{}", e);
                        app.msg_kind = 3;
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::Settings => {
            commit_edit(app);
            app.page = 1;
            app.edit = None;
            app.layout();
            resize_window(hwnd, H_SET);
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::Back => {
            commit_edit(app);
            app.page = 0;
            app.edit = None;
            app.layout();
            resize_window(hwnd, H);
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::ToggleAutostart => {
            app.cfg.autostart = !app.cfg.autostart;
            let _ = set_autostart(app.cfg.autostart);
            let _ = app.cfg.save();
            app.cfg_path = config::Config::path();
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::ToggleMinimize => {
            app.cfg.minimize_to_tray = !app.cfg.minimize_to_tray;
            let _ = app.cfg.save();
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::ToggleMcp => {
            app.cfg.mcp_enabled = !app.cfg.mcp_enabled;
            if app.cfg.mcp_enabled {
                let _ = start_mcp(app);
            } else {
                stop_mcp(app);
            }
            let _ = app.cfg.save();
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::ToggleTelemetry => {
            app.cfg.telemetry_enabled = !app.cfg.telemetry_enabled;
            if app.cfg.telemetry_enabled && app.cfg.telemetry_client.is_empty() {
                app.cfg.telemetry_client = config::Config::new_client_id();
            }
            let _ = app.cfg.save();
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::EditPort => {
            commit_edit(app);
            app.edit = Some(Action::EditPort);
            // 进入编辑就清空，避免在旧值后面接着输入（8787 → 87879090）
            app.edit_buf.clear();
            SetFocus(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::EditEndpoint => {
            commit_edit(app);
            app.edit = Some(Action::EditEndpoint);
            app.edit_buf.clear();
            SetFocus(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::SaveCfg => {
            commit_edit(app);
            let _ = set_autostart(app.cfg.autostart);
            match app.cfg.save() {
                Ok(p) => {
                    app.cfg_path = p.clone();
                    app.msg = format!("已保存：{}", p.display());
                    app.msg_kind = 1;
                }
                Err(e) => {
                    app.msg = format!("保存失败：{}", e);
                    app.msg_kind = 3;
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::ResetCfg => {
            app.cfg = config::Config::default();
            app.edit = None;
            let _ = set_autostart(false);
            let _ = app.cfg.save();
            app.cfg_path = config::Config::path();
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        Action::OpenCfg => {
            let dir = app
                .cfg_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData\Keil5Toolbox"));
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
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
pub fn run(target: PathBuf, d: dict::Dict) -> i32 {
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
            mcp_child: None,
            f_title: 0,
            f_status: 0,
            f_body: 0,
            f_small: 0,
        };
        // 上次明确选过的目标优先于自动探测
        app.cfg = config::Config::load();
        if !app.cfg.uv4.is_empty() {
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
            let _ = start_mcp(&mut app);
        }
        if app.state == patch::FileState::Missing {
            app.msg = "没有找到 UV4.exe。用命令行参数 --target 指定路径，或把工具放到 Keil 安装目录旁。".into();
            app.msg_kind = 3;
        } else if app.state == patch::FileState::Original {
            app.msg = "点「开始汉化」即可。第一次会自动把原版备份成 UV4.exe.keilcn-bak。".into();
            app.msg_kind = 0;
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
fn commit_edit(app: &mut App) {
    if let Some(a) = app.edit.take() {
        let v = app.edit_buf.trim().to_string();
        match a {
            Action::EditPort => {
                if let Ok(p) = v.parse::<u16>() {
                    if p > 0 {
                        app.cfg.mcp_port = p;
                    }
                }
            }
            Action::EditEndpoint => app.cfg.telemetry_endpoint = v,
            _ => {}
        }
        app.edit_buf.clear();
    }
}

fn resize_window(hwnd: Hwnd, h: i32) {
    unsafe {
        let dpi = {
            let d = GetDpiForSystem();
            if d == 0 {
                96
            } else {
                d
            }
        };
        let mut rc = std::mem::zeroed::<Rect>();
        GetWindowRect(hwnd, &mut rc);
        let w = rc.right - rc.left;
        let nh = h * dpi as i32 / 96;
        let _ = SetWindowPos(hwnd, 0, rc.left, rc.top, w, nh, 0x0004 | 0x0010);
    }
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
            if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, 0x0002, &mut key) == 0 {
                RegDeleteValueW(key, name.as_ptr());
                RegCloseKey(key);
            }
            return Ok(());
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

fn start_mcp(app: &mut App) -> Result<(), String> {
    if app.mcp_child.is_some() {
        return Ok(());
    }
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let child = std::process::Command::new(exe)
        .args([
            "mcp",
            "--http",
            "--port",
            &app.cfg.mcp_port.to_string(),
        ])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    app.mcp_child = Some(child);
    Ok(())
}

fn stop_mcp(app: &mut App) {
    if let Some(mut c) = app.mcp_child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// 命令行模式：控制台子系统被去掉后，需要自己挂一个控制台才能看到输出
pub fn attach_console() {
    unsafe {
        if GetConsoleWindow() == 0 && AllocConsole() != 0 {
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