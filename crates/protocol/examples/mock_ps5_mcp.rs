//! Host-side mock HTTP server powered by `ps5-mcp-core` + `ps5-input-protocol`
//! verifying wire compatibility with the official MCP SDK `streamable_http_client`.

use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::time::Instant;

use ps5_input_protocol::auth::{AuthGuard, AuthOutcome};
use ps5_input_protocol::http::{
    parse_content_length_header, parse_http_request_line, parse_pin_header, resolve_http_route,
    HttpMethod, HttpRoute,
};
use ps5_input_protocol::mcp_json::{
    parse_macro_step, parse_tool_arguments, JsonArrayIter, McpToolCall, MCP_INSTRUCTIONS,
    MCP_TOOLS_JSON,
};
use ps5_input_protocol::VERSION;
use ps5_mcp_core::http::{
    send_auth_failure, send_cors_preflight, send_favicon_204, send_http_response,
    send_pin_required, HttpWriter,
};
use ps5_mcp_core::mcp::{handle_mcp_http, send_tool_text, McpServerInfo, McpToolHandler};

struct MockInputHandler;

impl McpToolHandler for MockInputHandler {
    fn server_info(&self) -> McpServerInfo {
        McpServerInfo {
            name: "ps5-inputd",
            version: VERSION,
            instructions: MCP_INSTRUCTIONS,
            tools_json: MCP_TOOLS_JSON,
        }
    }

    fn call_tool<W: HttpWriter>(
        &mut self,
        name: &str,
        arguments_json: &str,
        id_raw: &str,
        writer: &mut W,
    ) {
        let text = match parse_tool_arguments(name, arguments_json) {
            Ok(McpToolCall::Status { run_probe }) => {
                format!(r#"{{"ok":true,"version":"{VERSION}","probe":{run_probe}}}"#)
            }
            Ok(McpToolCall::PressRepeat { mask, hold_ms, repeat, .. }) => {
                format!(r#"{{"ok":true,"action":"press","mask":"{mask:08x}","hold_ms":{hold_ms},"repeat":{repeat}}}"#)
            }
            Ok(McpToolCall::PlayMacro { steps_array_raw, release_at_end }) => {
                let count = JsonArrayIter::new(steps_array_raw)
                    .unwrap()
                    .filter(|s| parse_macro_step(s).is_ok())
                    .count();
                format!(r#"{{"ok":true,"action":"play_macro","steps_executed":{count},"release_at_end":{release_at_end}}}"#)
            }
            Ok(_) => r#"{"ok":true}"#.to_string(),
            Err(e) => {
                send_tool_text(writer, id_raw, &format!("{e:?}"), true);
                return;
            }
        };
        send_tool_text(writer, id_raw, &text, false);
    }
}

fn main() {
    let pin_str = env::args().nth(1).unwrap_or_else(|| "654321".to_string());
    let mut pin = [0u8; 6];
    pin.copy_from_slice(&pin_str.as_bytes()[..6]);
    let mut auth = AuthGuard::new(pin);
    let mut handler = MockInputHandler;
    let start = Instant::now();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    println!("READY {port}");
    let _ = std::io::stdout().flush();

    for stream in listener.incoming().flatten() {
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 {
            continue;
        }
        let Some(req) = parse_http_request_line(&first) else {
            continue;
        };

        let mut pin_hdr = String::new();
        let mut content_len = 0usize;
        loop {
            let mut h = String::new();
            let n = reader.read_line(&mut h).unwrap_or(0);
            if n == 0 || h == "\r\n" || h == "\n" {
                break;
            }
            if let Some(p) = parse_pin_header(&h) {
                pin_hdr = p.to_string();
            } else if let Some(cl) = parse_content_length_header(&h) {
                content_len = cl;
            }
        }

        let mut body_bytes = vec![0u8; content_len];
        if content_len > 0 && reader.read_exact(&mut body_bytes).is_err() {
            continue;
        }
        let body = String::from_utf8_lossy(&body_bytes).to_string();

        match resolve_http_route(req) {
            Ok(HttpRoute::CorsPreflight) => send_cors_preflight(&mut writer),
            Ok(HttpRoute::Favicon) => send_favicon_204(&mut writer),
            Ok(HttpRoute::Status) => {
                send_http_response(
                    &mut writer,
                    "200 OK",
                    "application/json",
                    format!(r#"{{"ok":true,"version":"{VERSION}","mcp_endpoint":"/mcp"}}"#).as_bytes(),
                    true,
                );
            }
            Ok(HttpRoute::McpEndpoint) => {
                if req.method == HttpMethod::Get || req.method == HttpMethod::Delete {
                    handle_mcp_http(req.method, "", &mut handler, &mut writer);
                    continue;
                }
                if pin_hdr.is_empty() {
                    send_pin_required(&mut writer);
                    continue;
                }
                match auth.verify(pin_hdr.as_bytes(), start.elapsed().as_millis() as u64) {
                    AuthOutcome::Accepted => handle_mcp_http(req.method, &body, &mut handler, &mut writer),
                    other => send_auth_failure(&mut writer, other),
                }
            }
            _ => send_http_response(&mut writer, "404 Not Found", "application/json", b"{\"ok\":false}", true),
        }
    }
}
