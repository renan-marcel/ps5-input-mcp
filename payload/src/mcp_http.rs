//! Native PS5 Streamable HTTP MCP (`2025-03-26`) handler (`POST/GET/DELETE /mcp`).
//!
//! Runs directly inside `ps5-inputd.elf` with zero heap allocation so AI agents
//! connect straight to `http://<PS5_IP>:9096/mcp` with `X-PIN` or `Authorization: Bearer`.

use core::ffi::c_int;
use core::fmt::Write;

use ps5_input_protocol::command::Command;
use ps5_input_protocol::http::HttpMethod;
use ps5_input_protocol::mcp_json::{
    negotiate_protocol_version, parse_jsonrpc_envelope, parse_macro_step, parse_mcp_tool_call,
    JsonArrayIter, MacroStep, McpParseError, McpToolCall, MCP_INSTRUCTIONS, MCP_TOOLS_JSON,
};
use ps5_input_protocol::pad::TouchPoint;
use ps5_input_protocol::VERSION;

use crate::buf::StackBuf;
use crate::hid::VirtualPad;
use crate::{execute_pad_command, send_bytes, send_http_response, sleep_interruptible};

fn write_json_escaped<const N: usize>(out: &mut StackBuf<N>, raw: &str) {
    for b in raw.bytes() {
        match b {
            b'"' => {
                let _ = out.write_str("\\\"");
            }
            b'\\' => {
                let _ = out.write_str("\\\\");
            }
            b'\n' => {
                let _ = out.write_str("\\n");
            }
            b'\r' => {
                let _ = out.write_str("\\r");
            }
            b'\t' => {
                let _ = out.write_str("\\t");
            }
            _ => {
                let s = [b];
                if let Ok(ch) = core::str::from_utf8(&s) {
                    let _ = out.write_str(ch);
                }
            }
        }
    }
}

fn send_http_parts(cfd: c_int, status: &str, content_type: &str, parts: &[&[u8]]) {
    let mut total_len = 0usize;
    for p in parts {
        total_len += p.len();
    }
    let mut hdr = StackBuf::<512>::new();
    let _ = write!(
        hdr,
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: X-PIN, Authorization, Content-Type, Accept, Mcp-Session-Id, MCP-Protocol-Version\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status, content_type, total_len
    );
    if !send_bytes(cfd, hdr.as_str().as_bytes()) {
        return;
    }
    for p in parts {
        if !p.is_empty() && !send_bytes(cfd, p) {
            return;
        }
    }
}

fn send_tool_result(cfd: c_int, id_raw: &str, payload_text: &str, is_error: bool) {
    let mut prefix = StackBuf::<160>::new();
    let _ = write!(
        prefix,
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"",
        id_raw
    );
    let mut escaped = StackBuf::<1024>::new();
    write_json_escaped(&mut escaped, payload_text);
    let suffix = if is_error {
        "\"}],\"isError\":true}}"
    } else {
        "\"}],\"isError\":false}}"
    };
    send_http_parts(
        cfd,
        "200 OK",
        "application/json",
        &[
            prefix.as_str().as_bytes(),
            escaped.as_str().as_bytes(),
            suffix.as_bytes(),
        ],
    );
}

fn send_jsonrpc_error(cfd: c_int, id_raw: &str, code: i32, message: &str) {
    let mut body = StackBuf::<384>::new();
    let _ = write!(
        body,
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{},\"message\":\"",
        id_raw, code
    );
    write_json_escaped(&mut body, message);
    let _ = body.write_str("\"}}");
    send_http_response(cfd, "200 OK", "application/json", body.as_str().as_bytes(), true);
}

pub fn handle_mcp_endpoint(
    cfd: c_int,
    method: HttpMethod,
    body: &str,
    fw_str: &str,
    pad: &mut VirtualPad,
) {
    match method {
        HttpMethod::Get => {
            // Per MCP Streamable HTTP 2025-03-26: return 405 if server does not offer GET SSE stream.
            let resp = "HTTP/1.1 405 Method Not Allowed\r\nAllow: POST, DELETE, OPTIONS\r\nContent-Type: application/json\r\nContent-Length: 43\r\nConnection: close\r\n\r\n{\"error\":\"GET SSE stream is not offered\"}";
            let _ = send_bytes(cfd, resp.as_bytes());
            return;
        }
        HttpMethod::Delete => {
            send_http_response(cfd, "204 No Content", "text/plain", b"", false);
            return;
        }
        HttpMethod::Post => {}
        _ => {
            send_http_response(cfd, "405 Method Not Allowed", "application/json", b"{\"error\":\"method_not_allowed\"}", true);
            return;
        }
    }

    let env = match parse_jsonrpc_envelope(body) {
        Ok(e) => e,
        Err(McpParseError::InvalidJson) => {
            send_http_response(
                cfd,
                "400 Bad Request",
                "application/json",
                b"{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"Parse error\"}}",
                true,
            );
            return;
        }
        Err(_) => {
            send_http_response(
                cfd,
                "400 Bad Request",
                "application/json",
                b"{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32600,\"message\":\"Invalid Request\"}}",
                true,
            );
            return;
        }
    };

    // Notifications (no `id`, or `notifications/*`) MUST return 202 Accepted with empty body.
    let Some(id_raw) = env.id_raw else {
        send_http_response(cfd, "202 Accepted", "text/plain", b"", false);
        return;
    };
    if env.method.starts_with("notifications/") {
        send_http_response(cfd, "202 Accepted", "text/plain", b"", false);
        return;
    }

    match env.method {
        "initialize" => {
            let negotiated = negotiate_protocol_version(env.params_raw);
            let mut resp = StackBuf::<1024>::new();
            let _ = write!(
                resp,
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":\"{}\",\"capabilities\":{{\"tools\":{{\"listChanged\":false}}}},\"serverInfo\":{{\"name\":\"ps5-inputd\",\"version\":\"{}\"}},\"instructions\":\"",
                id_raw, negotiated, VERSION
            );
            write_json_escaped(&mut resp, MCP_INSTRUCTIONS);
            let _ = resp.write_str("\"}}");
            send_http_response(cfd, "200 OK", "application/json", resp.as_str().as_bytes(), true);
        }
        "ping" => {
            let mut resp = StackBuf::<128>::new();
            let _ = write!(resp, "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{}}}}", id_raw);
            send_http_response(cfd, "200 OK", "application/json", resp.as_str().as_bytes(), true);
        }
        "tools/list" => {
            let mut prefix = StackBuf::<128>::new();
            let _ = write!(
                prefix,
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"tools\":",
                id_raw
            );
            send_http_parts(
                cfd,
                "200 OK",
                "application/json",
                &[
                    prefix.as_str().as_bytes(),
                    MCP_TOOLS_JSON.as_bytes(),
                    b"}}",
                ],
            );
        }
        "tools/call" => {
            dispatch_mcp_tool(cfd, id_raw, env.params_raw, fw_str, pad);
        }
        _ => {
            send_jsonrpc_error(cfd, id_raw, -32601, "Method not found");
        }
    }
}

fn dispatch_mcp_tool(
    cfd: c_int,
    id_raw: &str,
    params_raw: Option<&str>,
    fw_str: &str,
    pad: &mut VirtualPad,
) {
    let call = match parse_mcp_tool_call(params_raw) {
        Ok(c) => c,
        Err(McpParseError::UnknownTool) => {
            send_tool_result(cfd, id_raw, "Unknown tool", true);
            return;
        }
        Err(McpParseError::InvalidArgs(msg)) => {
            send_tool_result(cfd, id_raw, msg, true);
            return;
        }
        Err(_) => {
            send_tool_result(cfd, id_raw, "Invalid tool call parameters", true);
            return;
        }
    };

    let mut tcp_out = StackBuf::<384>::new();
    let mut json_out = StackBuf::<512>::new();

    match call {
        McpToolCall::Status { run_probe } => {
            let mut text = StackBuf::<512>::new();
            if run_probe {
                let (hid_ok, def_uid) = pad.probe();
                let _ = write!(
                    text,
                    "{{\"ok\":true,\"version\":\"{}\",\"firmware\":\"{}\",\"connected\":{},\"user_id\":\"{:08x}\",\"handle\":\"{:08x}\",\"insert_mode\":\"{}\",\"probe\":{{\"hid_open\":{},\"default_user\":\"{:08x}\"}}}}",
                    VERSION,
                    fw_str,
                    pad.is_connected(),
                    pad.user_id(),
                    pad.handle(),
                    pad.insert_mode().as_str(),
                    hid_ok,
                    def_uid,
                );
            } else {
                let _ = write!(
                    text,
                    "{{\"ok\":true,\"version\":\"{}\",\"firmware\":\"{}\",\"connected\":{},\"user_id\":\"{:08x}\",\"handle\":\"{:08x}\",\"insert_mode\":\"{}\"}}",
                    VERSION,
                    fw_str,
                    pad.is_connected(),
                    pad.user_id(),
                    pad.handle(),
                    pad.insert_mode().as_str(),
                );
            }
            send_tool_result(cfd, id_raw, text.as_str(), false);
        }
        McpToolCall::Command(cmd) => {
            let (ok, _) = execute_pad_command(cmd, pad, &mut tcp_out, &mut json_out);
            send_tool_result(cfd, id_raw, json_out.as_str(), !ok);
        }
        McpToolCall::PressRepeat {
            mask,
            hold_ms,
            repeat,
            interval_ms,
        } => {
            let mut ok = true;
            for idx in 0..repeat {
                let (step_ok, _) = execute_pad_command(
                    Command::Press { mask, hold_ms },
                    pad,
                    &mut tcp_out,
                    &mut json_out,
                );
                if !step_ok {
                    ok = false;
                    break;
                }
                if idx + 1 < repeat && interval_ms > 0 {
                    sleep_interruptible(interval_ms);
                }
            }
            if ok {
                let mut text = StackBuf::<256>::new();
                let _ = write!(
                    text,
                    "{{\"ok\":true,\"action\":\"press\",\"mask\":\"{:08x}\",\"hold_ms\":{},\"repeat\":{}}}",
                    mask, hold_ms, repeat
                );
                send_tool_result(cfd, id_raw, text.as_str(), false);
            } else {
                send_tool_result(cfd, id_raw, json_out.as_str(), true);
            }
        }
        McpToolCall::TouchTap {
            finger_id,
            x,
            y,
            duration_ms,
        } => {
            let down = Command::Touch {
                count: 1,
                points: [TouchPoint { id: finger_id, x, y }, TouchPoint::default()],
            };
            let (ok1, _) = execute_pad_command(down, pad, &mut tcp_out, &mut json_out);
            if !ok1 {
                send_tool_result(cfd, id_raw, json_out.as_str(), true);
                return;
            }
            sleep_interruptible(duration_ms);
            let up = Command::Touch {
                count: 0,
                points: [TouchPoint::default(); 2],
            };
            let (ok2, _) = execute_pad_command(up, pad, &mut tcp_out, &mut json_out);
            if ok2 {
                let mut text = StackBuf::<256>::new();
                let _ = write!(
                    text,
                    "{{\"ok\":true,\"mode\":\"tap\",\"x\":{},\"y\":{},\"duration_ms\":{}}}",
                    x, y, duration_ms
                );
                send_tool_result(cfd, id_raw, text.as_str(), false);
            } else {
                send_tool_result(cfd, id_raw, json_out.as_str(), true);
            }
        }
        McpToolCall::TouchSwipe {
            finger_id,
            x,
            y,
            end_x,
            end_y,
            duration_ms,
            steps,
        } => {
            let step_ms = (duration_ms / steps).max(5);
            for i in 0..=steps {
                let cx = ((x as i32) + ((end_x as i32 - x as i32) * (i as i32)) / (steps as i32)) as u16;
                let cy = ((y as i32) + ((end_y as i32 - y as i32) * (i as i32)) / (steps as i32)) as u16;
                let cmd = Command::Touch {
                    count: 1,
                    points: [
                        TouchPoint {
                            id: finger_id,
                            x: cx,
                            y: cy,
                        },
                        TouchPoint::default(),
                    ],
                };
                let (ok, _) = execute_pad_command(cmd, pad, &mut tcp_out, &mut json_out);
                if !ok {
                    send_tool_result(cfd, id_raw, json_out.as_str(), true);
                    return;
                }
                if i < steps {
                    sleep_interruptible(step_ms);
                }
            }
            let up = Command::Touch {
                count: 0,
                points: [TouchPoint::default(); 2],
            };
            let (ok, _) = execute_pad_command(up, pad, &mut tcp_out, &mut json_out);
            if ok {
                let mut text = StackBuf::<256>::new();
                let _ = write!(
                    text,
                    "{{\"ok\":true,\"mode\":\"swipe\",\"from\":[{},{}],\"to\":[{},{}],\"steps\":{}}}",
                    x, y, end_x, end_y, steps
                );
                send_tool_result(cfd, id_raw, text.as_str(), false);
            } else {
                send_tool_result(cfd, id_raw, json_out.as_str(), true);
            }
        }
        McpToolCall::PlayMacro {
            steps_array_raw,
            release_at_end,
        } => {
            let Some(iter) = JsonArrayIter::new(steps_array_raw) else {
                send_tool_result(cfd, id_raw, "invalid steps array", true);
                return;
            };
            let mut count = 0u32;
            for elem in iter {
                if count >= 64 {
                    send_tool_result(cfd, id_raw, "macro exceeds 64 steps limit", true);
                    return;
                }
                let step = match parse_macro_step(elem) {
                    Ok(s) => s,
                    Err(McpParseError::InvalidArgs(msg)) => {
                        send_tool_result(cfd, id_raw, msg, true);
                        return;
                    }
                    Err(_) => {
                        send_tool_result(cfd, id_raw, "invalid macro step", true);
                        return;
                    }
                };
                match step {
                    MacroStep::Wait(ms) => sleep_interruptible(ms),
                    MacroStep::Command(cmd) => {
                        let (ok, _) = execute_pad_command(cmd, pad, &mut tcp_out, &mut json_out);
                        if !ok {
                            send_tool_result(cfd, id_raw, json_out.as_str(), true);
                            return;
                        }
                    }
                    MacroStep::TouchTap { x, y, duration_ms } => {
                        let down = Command::Touch {
                            count: 1,
                            points: [TouchPoint { id: 1, x, y }, TouchPoint::default()],
                        };
                        let (ok, _) = execute_pad_command(down, pad, &mut tcp_out, &mut json_out);
                        if !ok {
                            send_tool_result(cfd, id_raw, json_out.as_str(), true);
                            return;
                        }
                        sleep_interruptible(duration_ms);
                        let up = Command::Touch {
                            count: 0,
                            points: [TouchPoint::default(); 2],
                        };
                        let _ = execute_pad_command(up, pad, &mut tcp_out, &mut json_out);
                    }
                }
                count += 1;
            }
            if count == 0 {
                send_tool_result(cfd, id_raw, "steps array cannot be empty", true);
                return;
            }
            if release_at_end {
                let _ = execute_pad_command(
                    Command::Release { mask: None },
                    pad,
                    &mut tcp_out,
                    &mut json_out,
                );
            }
            let mut text = StackBuf::<256>::new();
            let _ = write!(
                text,
                "{{\"ok\":true,\"action\":\"play_macro\",\"steps_executed\":{},\"release_at_end\":{}}}",
                count, release_at_end
            );
            send_tool_result(cfd, id_raw, text.as_str(), false);
        }
    }
}
