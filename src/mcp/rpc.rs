//! JSON-RPC dispatch shared by line-delimited stdio and local HTTP.
use super::{parse_json, ToolDef, J, TOOLS};
use std::sync::Mutex;

pub(crate) const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

// µVision and the build logs are shared by all HTTP clients.
static TOOL_LOCK: Mutex<()> = Mutex::new(());

fn field_type(name: &str) -> &'static str {
    match name {
        "confirm" | "create_dirs" | "register" | "overwrite" => "boolean",
        "baud" | "duration_ms" | "timeout" | "start_line" | "end_line" | "max" | "max_files" | "lines" | "limit" => "integer",
        _ => "string",
    }
}

fn required(name: &str) -> &'static [&'static str] {
    match name {
        "keil_sread" => &["file"],
        "keil_ssearch" => &["pattern"],
        "keil_flash" => &["confirm"],
        "keil_write" => &["file", "content"],
        "keil_edit" => &["file", "start_line", "end_line", "new_content"],
        "keil_scaffold" => &["name"],
        "keil_project_init" => &["template", "destination", "project_file"],
        "keil_serial_read" => &["port"],
        _ => &[],
    }
}

fn schema(tool: &ToolDef) -> J {
    let mut props = vec![];
    for &(k, d) in tool.props {
        let ty = field_type(k);
        let mut fields = vec![
            ("type".into(), J::Str(ty.into())),
            ("description".into(), J::Str(d.into())),
        ];
        if ty == "integer" {
            fields.push(("minimum".into(), J::Num(1.)));
            fields.push(("maximum".into(), J::Num(i32::MAX as f64)));
        }
        props.push((k.into(), J::Obj(fields)));
    }
    let mut schema = vec![
        ("type".into(), J::Str("object".into())),
        ("properties".into(), J::Obj(props)),
    ];
    let keys = required(tool.name);
    if !keys.is_empty() {
        schema.push((
            "required".into(),
            J::Arr(keys.iter().map(|s| J::Str((*s).into())).collect()),
        ));
    }
    J::Obj(schema)
}

fn valid_arguments(t: &ToolDef, args: &J) -> bool {
    if !matches!(args, J::Obj(_)) || required(t.name).iter().any(|k| args.get(k).is_none()) {
        return false;
    }
    t.props.iter().all(|(k, _)| match args.get(k) {
        None => true,
        Some(value) => match field_type(k) {
            "boolean" => matches!(value, J::Bool(_)),
            "integer" => {
                matches!(value, J::Num(n) if n.fract()==0. && (1.0..=i32::MAX as f64).contains(n))
            }
            _ => matches!(value, J::Str(_)),
        },
    })
}

fn envelope(id: J, key: &str, payload: J) -> String {
    J::Obj(vec![
        ("jsonrpc".into(), J::Str("2.0".into())),
        ("id".into(), id),
        (key.into(), payload),
    ])
    .to_json()
}

fn error(id: J, code: i32, message: &str) -> String {
    envelope(
        id,
        "error",
        J::Obj(vec![
            ("code".into(), J::Num(code as f64)),
            ("message".into(), J::Str(message.into())),
        ]),
    )
}

fn initialize(params: &J) -> J {
    let requested = params.get("protocolVersion").map(J::as_str).unwrap_or("");
    let version = if PROTOCOLS.contains(&requested) {
        requested
    } else {
        PROTOCOLS[0]
    };
    J::Obj(vec![
        ("protocolVersion".into(), J::Str(version.into())),
        (
            "capabilities".into(),
            J::Obj(vec![("tools".into(), J::Obj(vec![]))]),
        ),
        (
            "serverInfo".into(),
            J::Obj(vec![
                ("name".into(), J::Str("keil-mcp".into())),
                ("version".into(), J::Str(env!("CARGO_PKG_VERSION").into())),
            ]),
        ),
    ])
}

fn list_tools() -> J {
    let list = TOOLS
        .iter()
        .map(|t| {
            J::Obj(vec![
                ("name".into(), J::Str(t.name.into())),
                ("description".into(), J::Str(t.desc.into())),
                ("inputSchema".into(), schema(t)),
            ])
        })
        .collect();
    J::Obj(vec![("tools".into(), J::Arr(list))])
}

fn call_tool(id: J, params: &J) -> String {
    let name = params.get("name").map(J::as_str).unwrap_or("");
    let Some(t) = TOOLS.iter().find(|t| t.name == name) else {
        return error(id, -32602, "Unknown or missing tool name");
    };
    let empty = J::Obj(vec![]);
    let args = params.get("arguments").unwrap_or(&empty);
    if !valid_arguments(t, args) {
        return error(id, -32602, "Invalid tool arguments");
    }
    let Ok(_guard) = TOOL_LOCK.try_lock() else {
        return error(id, -32000, "Another tool is running");
    };
    let started = std::time::Instant::now();
    let (is_error, text) = match (t.f)(args) {
        Ok(s) => (false, s),
        Err(e) => (true, format!("执行失败：{e}")),
    };
    super::audit::record(
        name,
        args,
        !is_error,
        text.len(),
        started.elapsed().as_millis(),
    );
    envelope(
        id,
        "result",
        J::Obj(vec![
            (
                "content".into(),
                J::Arr(vec![J::Obj(vec![
                    ("type".into(), J::Str("text".into())),
                    ("text".into(), J::Str(text)),
                ])]),
            ),
            ("isError".into(), J::Bool(is_error)),
        ]),
    )
}

/// A malformed JSON document or request envelope is distinct from a notification
/// (no response) and a well-formed request whose method or parameters are invalid.
pub(crate) fn handle_str(input: &str) -> Result<Option<String>, String> {
    let msg = parse_json(input).ok_or_else(|| error(J::Null, -32700, "Parse error"))?;
    let invalid = || error(J::Null, -32600, "Invalid request");
    if msg.get("jsonrpc").map(J::as_str) != Some("2.0") {
        return Err(invalid());
    }
    let Some(J::Str(method)) = msg.get("method") else {
        // Acknowledgement of a response from the client. Never dispatch a tool.
        if msg.get("id").is_some()
            && msg.get("method").is_none()
            && (msg.get("result").is_some() ^ msg.get("error").is_some())
        {
            return Ok(None);
        }
        return Err(invalid());
    };
    if method.is_empty() || msg.get("result").is_some() || msg.get("error").is_some() {
        return Err(invalid());
    }
    let id = match msg.get("id") {
        None => return Ok(None),
        Some(J::Str(s)) => J::Str(s.clone()),
        Some(J::Num(n)) if n.fract() == 0. && n.abs() <= 9_007_199_254_740_991. => J::Num(*n),
        _ => return Err(invalid()),
    };
    let empty = J::Obj(vec![]);
    let params = msg.get("params").unwrap_or(&empty);
    if !matches!(params, J::Obj(_)) {
        return Ok(Some(error(id, -32602, "Invalid params")));
    }
    Ok(Some(match method.as_str() {
        "initialize" => envelope(id, "result", initialize(params)),
        "ping" => envelope(id, "result", J::Obj(vec![])),
        "tools/list" => envelope(id, "result", list_tools()),
        "tools/call" => call_tool(id, params),
        _ => error(id, -32601, "Method not found"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_distinct_from_notifications() {
        for (request, code) in [
            ("{", -32700),
            ("[]", -32600),
            (r#"{"method":"ping","id":1}"#, -32600),
            (r#"{"jsonrpc":"2.0","method":"ping","id":null}"#, -32600),
            (r#"{"jsonrpc":"2.0","id":1,"method":"missing"}"#, -32601),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":[]}"#,
                -32602,
            ),
        ] {
            let response = handle_str(request).unwrap_or_else(Some).unwrap();
            let json = parse_json(&response).unwrap();
            assert_eq!(
                json.get("error").unwrap().get("code").unwrap().as_i64(),
                code
            );
        }
        for method in ["notifications/initialized", "tools/call", "ping"] {
            let request = format!(r#"{{"jsonrpc":"2.0","method":"{method}"}}"#);
            assert_eq!(handle_str(&request), Ok(None));
        }
    }

    #[test]
    fn initialize_negotiates_protocol_and_preserves_id() {
        for requested in PROTOCOLS.iter().copied().chain(["unknown"]) {
            let request = format!(
                r#"{{"jsonrpc":"2.0","id":"标识","method":"initialize","params":{{"protocolVersion":"{requested}"}}}}"#
            );
            let response = parse_json(&handle_str(&request).unwrap().unwrap()).unwrap();
            assert_eq!(response.get("id").unwrap().as_str(), "标识");
            let result = response.get("result").unwrap();
            assert_eq!(
                result.get("protocolVersion").unwrap().as_str(),
                if requested == "unknown" {
                    PROTOCOLS[0]
                } else {
                    requested
                }
            );
            assert_eq!(
                result
                    .get("serverInfo")
                    .unwrap()
                    .get("version")
                    .unwrap()
                    .as_str(),
                env!("CARGO_PKG_VERSION")
            );
        }
    }

    #[test]
    fn boolean_and_integer_schemas_match_validation() {
        for (name, key, kind, good, bad) in [
            (
                "keil_flash",
                "confirm",
                "boolean",
                r#"{"confirm":true}"#,
                r#"{"confirm":"true"}"#,
            ),
            (
                "keil_build",
                "timeout",
                "integer",
                r#"{"timeout":60}"#,
                r#"{"timeout":0.5}"#,
            ),
            (
                "keil_modules",
                "max_files",
                "integer",
                r#"{"max_files":50}"#,
                r#"{"max_files":-1}"#,
            ),
        ] {
            let tool = TOOLS.iter().find(|t| t.name == name).unwrap();
            assert_eq!(
                schema(tool)
                    .get("properties")
                    .unwrap()
                    .get(key)
                    .unwrap()
                    .get("type")
                    .unwrap()
                    .as_str(),
                kind
            );
            assert!(valid_arguments(tool, &parse_json(good).unwrap()));
            assert!(!valid_arguments(tool, &parse_json(bad).unwrap()));
        }
    }
}
