//! 只在 GUI 成功汉化后按用户选择发送计数，不生成或发送持久标识。
use crate::config::Config;
const AGENT: &str = concat!("Keil5Toolbox/", env!("CARGO_PKG_VERSION"));

fn body(hits: usize, menus: usize, dialogs: usize) -> String {
    format!(
        "{{\"event\":\"apply\",\"app\":\"keil5-toolbox\",\"version\":\"{}\",\"arch\":\"{}\",\"hits\":{},\"menus\":{},\"dialogs\":{}}}",
        crate::VERSION, std::env::consts::ARCH, hits, menus, dialogs
    )
}

pub fn send(cfg: &Config, hits: usize, menus: usize, dialogs: usize) {
    if !cfg.telemetry_enabled || !valid_endpoint(&cfg.telemetry_endpoint) {
        return;
    }
    let endpoint = cfg.telemetry_endpoint.clone();
    let _ = std::thread::Builder::new()
        .name("usage-counts".into())
        .spawn(move || {
            let _ = post_json(&endpoint, &body(hits, menus, dialogs));
        });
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
        fn WinHttpSetOption(h: Handle, option: u32, value: *const u32, size: u32) -> i32;
        fn WinHttpSetTimeouts(
            h: Handle,
            resolve: i32,
            connect: i32,
            send: i32,
            receive: i32,
        ) -> i32;
        fn WinHttpCloseHandle(h: Handle) -> i32;
    }

    const SECURE: u32 = 0x0080_0000;

    let (host, port, path) = split_url(url)?;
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
        WinHttpSetTimeouts(session, 3000, 3000, 3000, 3000);
        let conn = WinHttpConnect(session, whost.as_ptr(), port, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return None;
        }
        let flags = SECURE;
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

        // WINHTTP_OPTION_DISABLE_FEATURE = 63, WINHTTP_DISABLE_REDIRECTS = 2.
        // 用户只授权发送到设置中的地址。
        if WinHttpSetOption(req, 63, &2, 4) == 0 {
            WinHttpCloseHandle(req);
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

pub fn valid_endpoint(url: &str) -> bool {
    split_url(url).is_some()
}

fn split_url(url: &str) -> Option<(String, u16, String)> {
    if url.contains(['\\', '#']) || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, "/"),
    };
    let (host, port) = match authority.split_once(':') {
        Some((host, p)) if p.bytes().all(|c| c.is_ascii_digit()) => (host, p.parse::<u16>().ok()?),
        _ => (authority, 443),
    };
    if port == 0
        || host.split('.').any(|part| {
            part.is_empty()
                || part.starts_with('-')
                || part.ends_with('-')
                || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return None;
    }
    Some((host.into(), port, path.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_https_only() {
        for url in [
            "",
            "http://example.org",
            "https://x:0/",
            "https://x:bad/a",
            "https://a@b/",
            "https://x/#bad",
            "https://x/\r\n",
        ] {
            assert!(!valid_endpoint(url));
        }
        assert!(valid_endpoint("https://counts.example.org:8443/v1"));
    }
    #[test]
    fn anonymous_event_fields() {
        let msg = crate::mcp::parse_json(&body(1, 2, 3)).unwrap();
        let crate::mcp::J::Obj(pairs) = msg else {
            panic!()
        };
        assert_eq!(
            pairs.into_iter().map(|(k, _)| k).collect::<Vec<_>>(),
            ["event", "app", "version", "arch", "hits", "menus", "dialogs"]
        );
    }
}
