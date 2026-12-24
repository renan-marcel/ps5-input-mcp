//! Host-side mock HTTP server exercising the exact `ps5-input-protocol` `#![no_std]`
//! MCP Streamable HTTP (`2025-03-26`) parser, auth guard, and tool catalog so official
//! MCP SDK clients (`streamable_http_client`) can verify wire compatibility end-to-end.

use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Instant;

use ps5_input_protocol::auth::{AuthGuard, AuthOutcome};
use ps5_input_protocol::http::{
    parse_content_length_header, parse_http_request_line, parse_pin_header, resolve_http_route,
    HttpMethod, HttpRoute,
};
use ps5_input_protocol::mcp_json::{
    negotiate_protocol_version, parse_jsonrpc_envelope, parse_macro_step, parse_mcp_tool_call,
    JsonArrayIter, McpToolCall, MCP_INSTRUCTIONS, MCP_TOOLS_JSON,
};
use ps5_input_protocol::VERSION;

fn escape_json(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

fn send_http(stream: &mut TcpStream, status: &str, ctype: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn main() {
    let pin_str = env::args().nth(1).unwrap_or_else(|| "654321".to_string());
    let mut pin = [0u8; 6];
    pin.copy_from_slice(&pin_str.as_bytes()[..6]);
    let mut auth = AuthGuard::new(pin);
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
            Ok(HttpRoute::Status) => {
                send_http(
                    &mut writer,
                    "200 OK",
                    "application/json",
                    &format!(r#"{{"ok":true,"version":"{VERSION}","mcp_endpoint":"/mcp"}}"#),
                );
            }
            Ok(HttpRoute::McpEndpoint) => {
                if req.method == HttpMethod::Get {
                    let _ = writer.write_all(
                        b"HTTP/1.1 405 Method Not Allowed\r\nAllow: POST, DELETE, OPTIONS\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                if req.method == HttpMethod::Delete {
                    send_http(&mut writer, "204 No Content", "text/plain", "");
                    continue;
                }
                if pin_hdr.is_empty() {
                    send_http(
                        &mut writer,
                        "401 Unauthorized",
                        "application/json",
                        r#"{"ok":false,"error":"pin_required"}"#,
                    );
                    continue;
                }
                let now_ms = start.elapsed().as_millis() as u64;
                match auth.verify(pin_hdr.as_bytes(), now_ms) {
                    AuthOutcome::Accepted => {}
                    AuthOutcome::Rejected { remaining_tries } => {
                        send_http(
                            &mut writer,
                            "401 Unauthorized",
                            "application/json",
                            &format!(r#"{{"ok":false,"error":"auth_failed","remaining_tries":{remaining_tries}}}"#),
                        );
                        continue;
                    }
                    AuthOutcome::Locked { remaining_ms } => {
                        send_http(
                            &mut writer,
                            "429 Too Many Requests",
                            "application/json",
                            &format!(r#"{{"ok":false,"error":"locked","remaining_ms":{remaining_ms}}}"#),
                        );
                        continue;
                    }
                }

                let Ok(env) = parse_jsonrpc_envelope(&body) else {
                    send_http(&mut writer, "400 Bad Request", "application/json", r#"{"error":"bad_json"}"#);
                    continue;
                };
                let Some(id_raw) = env.id_raw else {
                    send_http(&mut writer, "202 Accepted", "text/plain", "");
                    continue;
                };
                if env.method.starts_with("notifications/") {
                    send_http(&mut writer, "202 Accepted", "text/plain", "");
                    continue;
                }
                match env.method {
                    "initialize" => {
                        let proto = negotiate_protocol_version(env.params_raw);
                        let resp = format!(
                            r#"{{"jsonrpc":"2.0","id":{id_raw},"result":{{"protocolVersion":"{proto}","capabilities":{{"tools":{{"listChanged":false}}}},"serverInfo":{{"name":"ps5-inputd","version":"{VERSION}"}},"instructions":"{}"}}}}"#,
                            escape_json(MCP_INSTRUCTIONS)
                        );
                        send_http(&mut writer, "200 OK", "application/json", &resp);
                    }
                    "ping" => {
                        send_http(
                            &mut writer,
                            "200 OK",
                            "application/json",
                            &format!(r#"{{"jsonrpc":"2.0","id":{id_raw},"result":{{}}}}"#),
                        );
                    }
                    "tools/list" => {
                        let resp = format!(
                            r#"{{"jsonrpc":"2.0","id":{id_raw},"result":{{"tools":{MCP_TOOLS_JSON}}}}}"#
                        );
                        send_http(&mut writer, "200 OK", "application/json", &resp);
                    }
                    "tools/call" => {
                        let text = match parse_mcp_tool_call(env.params_raw) {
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
                            Err(e) => format!(r#"{{"ok":false,"error":"{e:?}"}}"#),
                        };
                        let resp = format!(
                            r#"{{"jsonrpc":"2.0","id":{id_raw},"result":{{"content":[{{"type":"text","text":"{}"}}],"isError":false}}}}"#,
                            escape_json(&text)
                        );
                        send_http(&mut writer, "200 OK", "application/json", &resp);
                    }
                    _ => {
                        send_http(
                            &mut writer,
                            "200 OK",
                            "application/json",
                            &format!(r#"{{"jsonrpc":"2.0","id":{id_raw},"error":{{"code":-32601,"message":"Method not found"}}}}"#),
                        );
                    }
                }
            }
            _ => send_http(&mut writer, "404 Not Found", "application/json", r#"{"ok":false}"#),
        }
    }
}
