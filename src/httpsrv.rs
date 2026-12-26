//! MCP over HTTP（Streamable HTTP 的最小实现）
//!
//! 只用 `std::net`：µVision 工具链上常有企业代理/杀软，引第三方 HTTP 栈反而更难审计。
//! 协议侧完全复用 `mcp::handle_str`，stdio 与 HTTP 走同一套 JSON-RPC 逻辑。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

pub fn serve(host: &str, port: u16) -> i32 {
    let addr = format!("{}:{}", host, port);
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("MCP HTTP 监听 {} 失败：{}", addr, e);
            return 2;
        }
    };
    println!("keil5-toolbox MCP (HTTP) listening on http://{}/mcp", addr);
    println!("POST JSON-RPC 到 /mcp；GET / 可查看状态");
    let _ = std::io::stdout().flush();

    for conn in listener.incoming() {
        match conn {
            Ok(s) => {
                std::thread::spawn(move || {
                    let _ = handle_conn(s);
                });
            }
            Err(_) => continue,
        }
    }
    0
}

fn handle_conn(mut s: TcpStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(120)))?;
    s.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::new(s.try_clone()?);

    let mut start = String::new();
    if reader.read_line(&mut start)? == 0 {
        return Ok(());
    }
    let mut it = start.split_whitespace();
    let method = it.next().unwrap_or("").to_ascii_uppercase();
    let path = it.next().unwrap_or("/").to_string();

    let mut len: usize = 0;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 {
            break;
        }
        let t = h.trim_end();
        if t.is_empty() {
            break;
        }
        let lower = t.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
    }

    match method.as_str() {
        "OPTIONS" => respond(&mut s, 204, "text/plain; charset=utf-8", ""),
        "GET" => {
            let body = status_page(&path);
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        "POST" => {
            let take = len.min(16 * 1024 * 1024);
            let mut buf = vec![0u8; take];
            if take > 0 {
                reader.read_exact(&mut buf)?;
            }
            let body = String::from_utf8_lossy(&buf).to_string();
            match crate::mcp::handle_str(&body) {
                Some(resp) => respond(&mut s, 200, "application/json; charset=utf-8", &resp),
                None => respond(&mut s, 202, "application/json; charset=utf-8", ""),
            }
        }
        _ => respond(&mut s, 405, "text/plain; charset=utf-8", "method not allowed"),
    }
}

fn status_page(path: &str) -> String {
    let n = crate::mcp::TOOLS.len();
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Keil5 Toolbox MCP</title>\
<style>body{{font:14px/1.6 -apple-system,Segoe UI,sans-serif;margin:40px;color:#111}}\
code{{background:#f2f2f4;padding:2px 6px;border-radius:6px}}</style>\
<h2>Keil5 Toolbox · MCP server</h2>\
<p>状态：<strong>running</strong> · 工具数：{}</p>\
<p>把 MCP 客户端指向 <code>http://127.0.0.1:{}/mcp</code>（POST JSON-RPC 2.0）。</p>\
<p>当前请求路径：<code>{}</code></p>",
        n,
        crate::config::Config::load().mcp_port,
        path
    )
}

fn respond(s: &mut TcpStream, code: u16, ct: &str, body: &str) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\n\
Access-Control-Allow-Methods: POST, GET, OPTIONS\r\nConnection: close\r\n\r\n",
        code,
        reason(code),
        ct,
        body.as_bytes().len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body.as_bytes())?;
    s.flush()
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        405 => "Method Not Allowed",
        _ => "OK",
    }
}