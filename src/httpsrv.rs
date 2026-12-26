//! Local, stateless MCP over HTTP. One request per connection, JSON responses
//! only. The listening socket is owned by the GUI/CLI, never by a child process.
use crate::mcp;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_CONNECTIONS: usize = 8;
const MAX_HEADERS: u64 = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const JSON: &str = "application/json; charset=utf-8";

pub struct Server {
    port: u16,
    stopping: Arc<AtomicBool>,
    listener: Option<JoinHandle<io::Result<()>>>,
}

impl Server {
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn is_running(&self) -> bool {
        self.listener.as_ref().is_some_and(|j| !j.is_finished())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            listener.thread().unpark();
            let _ = listener.join();
        }
    }
}

/// Bind synchronously so a port conflict never appears as a successful start.
pub fn start(port: u16) -> io::Result<Server> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let stopping = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&stopping);
    let worker = thread::Builder::new()
        .name("mcp-listener".into())
        .spawn(move || accept(listener, port, stop))?;
    Ok(Server {
        port,
        stopping,
        listener: Some(worker),
    })
}

pub fn serve(port: u16) -> i32 {
    match start(port) {
        Ok(mut server) => {
            println!(
                "Keil5 Toolbox MCP (HTTP) listening on http://127.0.0.1:{}/mcp",
                server.port()
            );
            let _ = io::stdout().flush();
            if let Some(worker) = server.listener.take() {
                match worker.join() {
                    Ok(Ok(())) => return 0,
                    Ok(Err(e)) => eprintln!("MCP HTTP 服务停止：{e}"),
                    Err(_) => eprintln!("MCP HTTP 监听线程已退出"),
                }
            }
            1
        }
        Err(e) => {
            eprintln!("MCP HTTP 监听 127.0.0.1:{port} 失败：{e}");
            2
        }
    }
}

fn accept(listener: TcpListener, port: u16, stop: Arc<AtomicBool>) -> io::Result<()> {
    let mut connections: Vec<Weak<TcpStream>> = Vec::new();
    let result = loop {
        if stop.load(Ordering::Acquire) {
            break Ok(());
        }
        let socket = match listener.accept() {
            Ok((s, peer)) if peer.ip().is_loopback() => Arc::new(s),
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::park_timeout(Duration::from_millis(20));
                continue;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                continue
            }
            Err(e) => break Err(e),
        };
        connections.retain(|c| c.strong_count() > 0);
        if connections.len() >= MAX_CONNECTIONS {
            let _ = socket.set_nonblocking(true);
            let _ = failure(&socket, 503);
            continue;
        }
        connections.push(Arc::downgrade(&socket));
        let stop = Arc::clone(&stop);
        let stream = Arc::clone(&socket);
        if thread::Builder::new()
            .name("mcp-client".into())
            .spawn(move || {
                let _ = handle(&stream, port, &stop);
            })
            .is_err()
        {
            let _ = socket.set_nonblocking(true);
            let _ = failure(&socket, 503);
        }
    };
    // Cancel unfinished reads before returning. Already running tools finish on
    // their own thread, so stopping the server cannot interrupt a file write.
    stop.store(true, Ordering::Release);
    for socket in connections.iter().filter_map(Weak::upgrade) {
        let _ = socket.shutdown(Shutdown::Both);
    }
    result
}

enum Route {
    Status,
    Rpc(usize),
    WrongMethod(&'static str),
}

fn route(input: &mut impl BufRead, port: u16) -> Result<Route, u16> {
    let mut source = input.take(MAX_HEADERS);
    let mut next_line = || {
        let mut line = String::new();
        source.read_line(&mut line).map_err(|_| 400u16)?;
        if !line.ends_with("\r\n") {
            return Err(if source.limit() == 0 { 431u16 } else { 400u16 });
        }
        line.truncate(line.len() - 2);
        if line.bytes().any(|c| (c < 0x20 && c != b'\t') || c == 0x7f) {
            return Err(400u16);
        }
        Ok(line)
    };
    let first = next_line()?;
    let mut words = first.split(' ');
    let (Some(method), Some(path), Some("HTTP/1.1" | "HTTP/1.0"), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(400);
    };
    let mut headers = std::collections::HashMap::new();
    loop {
        let header = next_line()?;
        if header.is_empty() {
            break;
        }
        let (key, value) = header.split_once(':').ok_or(400u16)?;
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err(400);
        }
        let key = key.to_ascii_lowercase();
        if matches!(key.as_str(), "transfer-encoding" | "content-encoding") {
            return Err(400);
        }
        if matches!(
            key.as_str(),
            "host" | "origin" | "content-length" | "content-type" | "mcp-protocol-version"
        ) && headers.insert(key, value.trim().to_owned()).is_some()
        {
            return Err(400);
        }
    }
    let host = headers.get("host").ok_or(400u16)?.to_ascii_lowercase();
    if !["127.0.0.1", "localhost"]
        .iter()
        .any(|name| host == format!("{name}:{port}") || (port == 80 && host == *name))
    {
        return Err(403);
    }
    if headers
        .get("origin")
        .is_some_and(|o| !o.eq_ignore_ascii_case(&format!("http://{host}")))
    {
        return Err(403);
    }
    match (method, path) {
        ("GET", "/") => Ok(Route::Status),
        ("POST", "/mcp") => {
            if headers
                .get("mcp-protocol-version")
                .is_some_and(|v| !mcp::PROTOCOLS.contains(&v.as_str()))
            {
                return Err(400);
            }
            let kind = headers.get("content-type").ok_or(415u16)?;
            if !kind
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
            {
                return Err(415);
            }
            let len = headers.get("content-length").ok_or(411u16)?;
            if !len.bytes().all(|b| b.is_ascii_digit()) {
                return Err(400);
            }
            let len = len.parse::<usize>().map_err(|_| 400u16)?;
            if len > MAX_BODY {
                return Err(413);
            }
            Ok(Route::Rpc(len))
        }
        (_, "/mcp") => Ok(Route::WrongMethod("POST")),
        (_, "/") => Ok(Route::WrongMethod("GET")),
        _ => Err(404),
    }
}

fn handle(socket: &TcpStream, port: u16, stop: &AtomicBool) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut input = BufReader::new(socket);
    match route(&mut input, port) {
        Err(code) => failure(socket, code),
        Ok(Route::WrongMethod(method)) => respond(
            socket,
            "405 Method Not Allowed",
            "text/plain",
            "",
            Some(method),
        ),
        Ok(Route::Status) => {
            let page = format!(
                "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>Keil5 Toolbox MCP</title>\
                <h2>Keil5 Toolbox · MCP server</h2><p>状态：running · 工具数：{}</p>\
                <p>POST JSON-RPC 到 <code>http://127.0.0.1:{port}/mcp</code></p></html>", mcp::TOOLS.len());
            respond(socket, "200 OK", "text/html; charset=utf-8", &page, None)
        }
        Ok(Route::Rpc(len)) => {
            let mut buf = vec![0; len];
            if input.read_exact(&mut buf).is_err() {
                return failure(socket, 400);
            }
            let Ok(body) = std::str::from_utf8(&buf) else {
                return failure(socket, 400);
            };
            if stop.load(Ordering::Acquire) {
                return failure(socket, 503);
            }
            match mcp::handle_str(body) {
                Ok(Some(reply)) => respond(socket, "200 OK", JSON, &reply, None),
                Ok(None) => respond(socket, "202 Accepted", JSON, "", None),
                Err(reply) => respond(socket, "400 Bad Request", JSON, &reply, None),
            }
        }
    }
}

fn failure(s: &TcpStream, code: u16) -> io::Result<()> {
    let status = match code {
        403 => "403 Forbidden",
        404 => "404 Not Found",
        411 => "411 Length Required",
        413 => "413 Payload Too Large",
        415 => "415 Unsupported Media Type",
        431 => "431 Request Header Fields Too Large",
        503 => "503 Service Unavailable",
        _ => "400 Bad Request",
    };
    respond(s, status, "text/plain", status, None)
}

fn respond(
    mut socket: &TcpStream,
    status: &str,
    kind: &str,
    body: &str,
    allow: Option<&str>,
) -> io::Result<()> {
    let allow = allow.map(|m| format!("Allow: {m}\r\n")).unwrap_or_default();
    write!(socket, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
        {allow}Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
        Content-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n",
        body.len())?;
    socket.write_all(body.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(port: u16, start: &str, extra: &str, body: &str) -> String {
        let mut peer = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(
            peer,
            "{start} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        peer.read_to_string(&mut response).unwrap();
        assert!(!response
            .to_lowercase()
            .contains("access-control-allow-origin"));
        response
    }

    #[test]
    fn start_conflict_shutdown_and_rebind() {
        let server = start(0).unwrap();
        let port = server.port();
        assert!(server.is_running());
        assert!(start(port).is_err());
        let status = request(port, "GET /", "", "");
        assert!(status.starts_with("HTTP/1.1 200"));
        assert!(status.contains(&format!("127.0.0.1:{port}/mcp")));
        let method = request(port, "GET /mcp", "", "");
        assert!(method.starts_with("HTTP/1.1 405") && method.contains("Allow: POST"));
        assert!(request(port, "POST /else", "", "").starts_with("HTTP/1.1 404"));
        drop(server);
        assert!(start(port).is_ok());
    }

    #[test]
    fn idle_clients_are_bounded_and_cancelled_on_drop() {
        let server = start(0).unwrap();
        let port = server.port();
        let connect = || {
            let peer = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            peer
        };
        let waiting: Vec<_> = (0..MAX_CONNECTIONS).map(|_| connect()).collect();
        let mut response = String::new();
        connect().read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 503"));
        drop(server);
        for mut peer in waiting {
            match peer.read(&mut [0]) {
                Ok(0) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                other => panic!("idle connection was not cancelled: {other:?}"),
            }
        }
        assert!(start(port).is_ok());
    }

    #[test]
    fn json_responses_notifications_and_errors() {
        let server = start(0).unwrap();
        let post = |body| {
            request(
                server.port(),
                "POST /mcp",
                "Content-Type: application/json; charset=utf-8\r\n",
                body,
            )
        };
        let reply = post(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
        assert!(reply.starts_with("HTTP/1.1 200"));
        assert!(reply.contains("keil_doctor"));
        let note = post(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        assert!(note.starts_with("HTTP/1.1 202") && note.ends_with("\r\n\r\n"));
        let bad = post("{");
        assert!(bad.starts_with("HTTP/1.1 400") && bad.contains("-32700"));
    }

    #[test]
    fn validates_local_host_origin_framing_and_size() {
        let parse = |fields: &str| {
            let input = format!("POST /mcp HTTP/1.1\r\n{fields}\r\n");
            route(&mut input.as_bytes(), 8787)
        };
        let host = "Host: localhost:8787\r\n";
        let json = "Content-Type: application/json\r\n";
        let len = "Content-Length: 10\r\n";
        assert!(matches!(
            parse(&format!(
                "{host}{json}{len}Origin: http://localhost:8787\r\n"
            )),
            Ok(Route::Rpc(10))
        ));
        for (fields, code) in [
            (format!("{json}{len}"), 400),
            (format!("Host: example.invalid\r\n{json}{len}"), 403),
            (format!("Host: 127.0.0.1:1234\r\n{json}{len}"), 403),
            (format!("{host}{json}{len}Origin: null\r\n"), 403),
            (
                format!("{host}{json}{len}Origin: https://example.invalid\r\n"),
                403,
            ),
            (
                format!("{host}{json}{len}Transfer-Encoding: chunked\r\n"),
                400,
            ),
            (format!("{host}{json}{len}{len}"), 400),
            (format!("{host}{json}{host}{len}"), 400),
            (format!("{host}{json}"), 411),
            (format!("{host}Content-Type: text/plain\r\n{len}"), 415),
            (
                format!("{host}{json}Content-Length: {}\r\n", MAX_BODY + 1),
                413,
            ),
            (
                format!("{host}X-Pad: {}\r\n", "x".repeat(MAX_HEADERS as usize)),
                431,
            ),
        ] {
            assert_eq!(parse(&fields).err(), Some(code));
        }
    }
}
