//! 可关闭的匿名使用统计
//!
//! 默认**关闭**，且必须同时满足三个条件才会发一条：设置里勾选启用、
//! 填了接收端地址、有匿名标识。上报内容只有事件名、版本、CPU 架构和
//! 三个计数（替换条数/菜单块数/对话框块数），不含路径、工程名、机器名。
//!
//! 传输用系统自带的 WinHTTP，不引第三方 crate，也不走 IE 代理设置。

use crate::config::Config;

const AGENT: &str = "Keil5Toolbox/2.2";

pub fn enabled() -> bool {
    let c = Config::load();
    c.telemetry_enabled && !c.telemetry_endpoint.is_empty()
}

/// 上报一条事件；不阻塞调用方，失败静默。
pub fn send(event: &str, hits: u32, menus: u32, dialogs: u32) {
    let mut cfg = Config::load();
    if !cfg.telemetry_enabled || cfg.telemetry_endpoint.is_empty() {
        return;
    }
    if cfg.telemetry_client.is_empty() {
        cfg.telemetry_client = Config::new_client_id();
        let _ = cfg.save();
    }
    let body = format!(
        "{{\"event\":\"{}\",\"app\":\"keil5-toolbox\",\"version\":\"{}\",\"arch\":\"{}\",\"client\":\"{}\",\"hits\":{},\"menus\":{},\"dialogs\":{}}}",
        escape(event),
        crate::VERSION,
        std::env::consts::ARCH,
        escape(&cfg.telemetry_client),
        hits,
        menus,
        dialogs
    );
    let endpoint = cfg.telemetry_endpoint.clone();
    std::thread::spawn(move || {
        let _ = post_json(&endpoint, &body);
    });
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c if (c as u32) < 0x20 => o.push_str(" "),
            c => o.push(c),
        }
    }
    o
}

#[cfg(windows)]
fn post_json(url: &str, body: &str) -> Option<()> {
    use std::ffi::c_void;

    type Handle = *mut c_void;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access: u32,
            proxy: *const u16,
            bypass: *const u16,
            flags: u32,
        ) -> Handle;
        fn WinHttpConnect(session: Handle, host: *const u16, port: u16, reserved: u32) -> Handle;
        fn WinHttpOpenRequest(
            connect: Handle,
            verb: *const u16,
            path: *const u16,
            version: *const u16,
            referrer: *const u16,
            accept: *const u16,
            flags: u32,
        ) -> Handle;
        fn WinHttpSendRequest(
            request: Handle,
            headers: *const u16,
            headers_len: u32,
            optional: *mut c_void,
            optional_len: u32,
            total_len: u32,
            context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(request: Handle, reserved: *mut c_void) -> i32;
        fn WinHttpCloseHandle(h: Handle) -> i32;
    }

    const SECURE: u32 = 0x0080_0000;

    let (host, port, path, secure) = split_url(url)?;
    let wide = |s: &str| -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    };

    let agent = wide(AGENT);
    let whost = wide(&host);
    let wpath = wide(&path);
    let verb = wide("POST");

    unsafe {
        let session = WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() {
            return None;
        }
        let conn = WinHttpConnect(session, whost.as_ptr(), port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return None;
        }
        let flags = if secure { SECURE } else { 0 };
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            wpath.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return None;
        }

        let headers = wide("Content-Type: application/json\r\n");
        let ok = WinHttpSendRequest(
            req,
            headers.as_ptr(),
            0xFFFF_FFFF,
            body.as_ptr() as *mut c_void,
            body.len() as u32,
            body.len() as u32,
            0,
        );
        let mut out = None;
        if ok != 0 && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0 {
            out = Some(());
        }
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
        out
    }
}

#[cfg(windows)]
fn split_url(url: &str) -> Option<(String, u16, String, bool)> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return None;
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rfind(':') {
        Some(i) => (
            &hostport[..i],
            hostport[i + 1..].parse::<u16>().unwrap_or(if secure { 443 } else { 80 }),
        ),
        None => (hostport, if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port, path.to_string(), secure))
}

#[cfg(not(windows))]
fn post_json(_url: &str, _body: &str) -> Option<()> {
    None
}