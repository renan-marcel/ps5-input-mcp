//! `ps5-inputd` — Resident `#![no_std]` Rust PS5 virtual DualSense daemon.
//!
//! Built on `renan-marcel/PS5_PayloadSDK` (`ps5-platform` + `ps5-sys`).
//! Serves BOTH:
//! - HTTP/1.1 REST API (`/api/*` with `X-PIN`) + embedded Web DualSense UI (`GET /`)
//! - Ultra-low-latency raw TCP ASCII protocol (`PING`, `AUTH`, `PRESS`, ...)
//! on the same TCP port (`9096` by default).
#![cfg_attr(not(test), no_std)]

mod buf;
mod hid;
mod mcp_http;
mod shim;

use core::ffi::{c_char, c_int, CStr};
use core::fmt::Write;
use core::time::Duration;

use ps5_input_protocol::auth::{is_valid_pin_bytes, AuthGuard, AuthOutcome};
use ps5_input_protocol::command::{parse_command, Command, ParseError, StickSide, TriggerSide};
use ps5_input_protocol::http::{
    parse_content_length_header, parse_http_request_line, parse_pin_header, resolve_http_route,
    HttpMethod, HttpRequestLine, HttpRoute, HttpRouteError,
};
use ps5_input_protocol::pad::{buttons, stick_milli_to_u8, STICK_CENTER};
use ps5_input_protocol::{DEADMAN_TIMEOUT_MS, DEFAULT_PORT, PIN_LEN, VERSION};

use crate::buf::StackBuf;
use crate::hid::VirtualPad;

const DATA_DIR: &CStr = c"/data/ps5-input-mcp";
const PIN_PATH: &CStr = c"/data/ps5-input-mcp/pin.txt";
const QUIET_PATH: &CStr = c"/data/ps5-input-mcp/quiet";
const WEB_UI_HTML: &str = include_str!("web_ui.html");

fn now_ms() -> u64 {
    ps5_platform::time::monotonic()
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn load_or_create_pin() -> [u8; PIN_LEN] {
    let _ = ps5_platform::fs::create_dir(DATA_DIR);

    if let Ok(mut f) = ps5_platform::fs::File::open(PIN_PATH) {
        let mut raw = [0u8; 16];
        if f.read_exact(&mut raw[..PIN_LEN]).is_ok() && is_valid_pin_bytes(&raw[..PIN_LEN]) {
            let mut pin = [0u8; PIN_LEN];
            pin.copy_from_slice(&raw[..PIN_LEN]);
            return pin;
        }
    }

    let mut rand = [0u8; PIN_LEN];
    unsafe { shim::ps5_shim_random_bytes(rand.as_mut_ptr(), PIN_LEN) };
    let mut pin = [0u8; PIN_LEN];
    for i in 0..PIN_LEN {
        pin[i] = b'0' + (rand[i] % 10);
    }

    let _ = ps5_platform::fs::remove_file(PIN_PATH);
    if let Ok(mut f) = ps5_platform::fs::File::create_new(PIN_PATH) {
        let mut line = [0u8; PIN_LEN + 1];
        line[..PIN_LEN].copy_from_slice(&pin);
        line[PIN_LEN] = b'\n';
        let _ = f.write_all(&line);
        let _ = f.close();
    }
    pin
}

fn parse_args(argc: c_int, argv: *const *const c_char) -> (u16, bool) {
    let mut port = DEFAULT_PORT;
    let mut quiet = unsafe { shim::ps5_shim_file_exists(QUIET_PATH.as_ptr()) != 0 };

    if argc <= 1 || argv.is_null() {
        return (port, quiet);
    }
    let mut i = 1isize;
    while i < argc as isize {
        let ptr = unsafe { *argv.offset(i) };
        if !ptr.is_null() {
            if let Ok(arg) = unsafe { CStr::from_ptr(ptr) }.to_str() {
                if arg == "--quiet" || arg == "-q" {
                    quiet = true;
                } else if arg == "--port" || arg == "-p" {
                    if i + 1 < argc as isize {
                        i += 1;
                        let next_ptr = unsafe { *argv.offset(i) };
                        if !next_ptr.is_null() {
                            if let Ok(pstr) = unsafe { CStr::from_ptr(next_ptr) }.to_str() {
                                if let Ok(p) = pstr.parse::<u16>() {
                                    if p > 0 {
                                        port = p;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    (port, quiet)
}

pub(crate) fn send_bytes(cfd: c_int, data: &[u8]) -> bool {
    unsafe { shim::ps5_shim_send_all(cfd, data.as_ptr(), data.len()) == 0 }
}

fn send_line(cfd: c_int, msg: &str) -> bool {
    send_bytes(cfd, msg.as_bytes())
}

fn read_line(cfd: c_int, out: &mut [u8], pad: &mut VirtualPad, idle_timeout_ms: Option<u32>) -> Option<usize> {
    let mut len = 0usize;
    let mut waited_ms = 0u32;
    loop {
        if unsafe { shim::ps5_shim_stop_requested() != 0 } {
            return None;
        }
        enforce_deadman(pad);

        let mut byte = 0u8;
        let rc = unsafe { shim::ps5_shim_recv_byte(cfd, &mut byte, 250) };
        if rc == 0 {
            if let Some(limit) = idle_timeout_ms {
                waited_ms = waited_ms.saturating_add(250);
                if waited_ms >= limit {
                    return None;
                }
            }
            continue;
        }
        if rc < 0 {
            return None;
        }
        waited_ms = 0;
        if byte == b'\n' {
            return Some(len);
        }
        if byte == b'\r' {
            continue;
        }
        if len < out.len() {
            out[len] = byte;
            len += 1;
        }
    }
}

fn enforce_deadman(pad: &mut VirtualPad) {
    if let Some(since) = pad.dirty_since_ms() {
        let now = now_ms();
        if now.saturating_sub(since) >= DEADMAN_TIMEOUT_MS {
            let _ = pad.reset_neutral(now);
        }
    }
}

pub(crate) fn sleep_interruptible(ms: u32) {
    let mut remaining = ms;
    while remaining > 0 {
        if unsafe { shim::ps5_shim_stop_requested() != 0 } {
            break;
        }
        let step = remaining.min(50);
        let _ = ps5_platform::time::sleep(Duration::from_millis(step as u64));
        remaining -= step;
    }
}

pub(crate) fn send_http_response(cfd: c_int, status: &str, content_type: &str, body: &[u8], send_body: bool) {
    let mut hdr = StackBuf::<512>::new();
    let _ = write!(
        hdr,
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: X-PIN, Authorization, Content-Type, Accept, Mcp-Session-Id, MCP-Protocol-Version\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    if send_bytes(cfd, hdr.as_str().as_bytes()) && send_body && !body.is_empty() {
        let _ = send_bytes(cfd, body);
    }
}

/// Shared execution of an authenticated pad command.
/// Writes a human-readable TCP line into `tcp_out` and a JSON payload into `json_out`.
/// Returns `(http_status_ok, shutdown_requested)`.
pub(crate) fn execute_pad_command(
    cmd: Command<'_>,
    pad: &mut VirtualPad,
    tcp_out: &mut StackBuf<384>,
    json_out: &mut StackBuf<512>,
) -> (bool, bool) {
    tcp_out.clear();
    json_out.clear();

    match cmd {
        Command::Probe => {
            let (hid_ok, def_uid) = pad.probe();
            let _ = writeln!(
                tcp_out,
                "OK hid_open={} default_user={:08x} connected={} insert_mode={} handle={:08x}",
                u8::from(hid_ok),
                def_uid,
                u8::from(pad.is_connected()),
                pad.insert_mode().as_str(),
                pad.handle(),
            );
            let _ = write!(
                json_out,
                "{{\"ok\":true,\"hid_open\":{},\"default_user\":\"{:08x}\",\"connected\":{},\"insert_mode\":\"{}\",\"handle\":\"{:08x}\"}}",
                hid_ok,
                def_uid,
                pad.is_connected(),
                pad.insert_mode().as_str(),
                pad.handle(),
            );
            (true, false)
        }
        Command::Connect { user_id } => match pad.connect(user_id) {
            Ok(()) => {
                let _ = writeln!(
                    tcp_out,
                    "OK CONNECTED user_id={:08x} handle={:08x} mode={}",
                    pad.user_id(),
                    pad.handle(),
                    pad.insert_mode().as_str(),
                );
                let _ = write!(
                    json_out,
                    "{{\"ok\":true,\"connected\":true,\"user_id\":\"{:08x}\",\"handle\":\"{:08x}\",\"insert_mode\":\"{}\"}}",
                    pad.user_id(),
                    pad.handle(),
                    pad.insert_mode().as_str(),
                );
                (true, false)
            }
            Err(rc) => {
                let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                (false, false)
            }
        },
        Command::Disconnect => {
            pad.disconnect();
            let _ = writeln!(tcp_out, "OK DISCONNECTED");
            let _ = write!(json_out, "{{\"ok\":true,\"connected\":false}}");
            (true, false)
        }
        Command::Press { mask, hold_ms } => {
            if !pad.is_connected() {
                if let Err(rc) = pad.connect(None) {
                    let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                    return (false, false);
                }
            }
            let prev = pad.state().buttons;
            pad.state_mut().buttons = prev | mask;
            if let Err(rc) = pad.flush_state(now_ms()) {
                let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                (false, false)
            } else {
                sleep_interruptible(hold_ms);
                pad.state_mut().buttons = prev;
                let _ = pad.flush_state(now_ms());
                let _ = writeln!(tcp_out, "OK PRESSED mask={:08x} hold_ms={}", mask, hold_ms);
                let _ = write!(
                    json_out,
                    "{{\"ok\":true,\"action\":\"press\",\"mask\":\"{:08x}\",\"hold_ms\":{}}}",
                    mask, hold_ms
                );
                (true, false)
            }
        }
        Command::Hold { mask } => {
            if !pad.is_connected() {
                if let Err(rc) = pad.connect(None) {
                    let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                    return (false, false);
                }
            }
            pad.state_mut().buttons |= mask;
            match pad.flush_state(now_ms()) {
                Ok(()) => {
                    let _ = writeln!(tcp_out, "OK HELD mask={:08x}", pad.state().buttons);
                    let _ = write!(
                        json_out,
                        "{{\"ok\":true,\"action\":\"hold\",\"mask\":\"{:08x}\"}}",
                        pad.state().buttons
                    );
                    (true, false)
                }
                Err(rc) => {
                    let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                    (false, false)
                }
            }
        }
        Command::Release { mask } => {
            let res = match mask {
                None => pad.reset_neutral(now_ms()),
                Some(m) => {
                    pad.state_mut().buttons &= !m;
                    if pad.is_connected() {
                        pad.flush_state(now_ms())
                    } else {
                        Ok(())
                    }
                }
            };
            match res {
                Ok(()) => {
                    let _ = writeln!(tcp_out, "OK RELEASED mask={:08x}", pad.state().buttons);
                    let _ = write!(
                        json_out,
                        "{{\"ok\":true,\"action\":\"release\",\"mask\":\"{:08x}\"}}",
                        pad.state().buttons
                    );
                    (true, false)
                }
                Err(rc) => {
                    let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                    (false, false)
                }
            }
        }
        Command::Stick {
            side,
            x_milli,
            y_milli,
            duration_ms,
        } => {
            if !pad.is_connected() {
                if let Err(rc) = pad.connect(None) {
                    let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                    return (false, false);
                }
            }
            let rx = stick_milli_to_u8(x_milli);
            let ry = stick_milli_to_u8(y_milli);
            match side {
                StickSide::Left => {
                    pad.state_mut().lx = rx;
                    pad.state_mut().ly = ry;
                }
                StickSide::Right => {
                    pad.state_mut().rx = rx;
                    pad.state_mut().ry = ry;
                }
            }
            if let Err(rc) = pad.flush_state(now_ms()) {
                let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                (false, false)
            } else {
                if duration_ms > 0 {
                    sleep_interruptible(duration_ms);
                    match side {
                        StickSide::Left => {
                            pad.state_mut().lx = STICK_CENTER;
                            pad.state_mut().ly = STICK_CENTER;
                        }
                        StickSide::Right => {
                            pad.state_mut().rx = STICK_CENTER;
                            pad.state_mut().ry = STICK_CENTER;
                        }
                    }
                    let _ = pad.flush_state(now_ms());
                }
                let side_name = match side {
                    StickSide::Left => "left",
                    StickSide::Right => "right",
                };
                let _ = writeln!(tcp_out, "OK STICK {} {} {}", side_name, rx, ry);
                let _ = write!(
                    json_out,
                    "{{\"ok\":true,\"action\":\"stick\",\"stick\":\"{}\",\"raw_x\":{},\"raw_y\":{},\"duration_ms\":{}}}",
                    side_name, rx, ry, duration_ms
                );
                (true, false)
            }
        }
        Command::Trigger {
            side,
            value,
            duration_ms,
        } => {
            if !pad.is_connected() {
                if let Err(rc) = pad.connect(None) {
                    let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                    return (false, false);
                }
            }
            let bit = match side {
                TriggerSide::L2 => buttons::L2,
                TriggerSide::R2 => buttons::R2,
            };
            match side {
                TriggerSide::L2 => pad.state_mut().l2 = value,
                TriggerSide::R2 => pad.state_mut().r2 = value,
            }
            if value >= 128 {
                pad.state_mut().buttons |= bit;
            } else {
                pad.state_mut().buttons &= !bit;
            }
            if let Err(rc) = pad.flush_state(now_ms()) {
                let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                (false, false)
            } else {
                if duration_ms > 0 {
                    sleep_interruptible(duration_ms);
                    match side {
                        TriggerSide::L2 => pad.state_mut().l2 = 0,
                        TriggerSide::R2 => pad.state_mut().r2 = 0,
                    }
                    pad.state_mut().buttons &= !bit;
                    let _ = pad.flush_state(now_ms());
                }
                let side_name = match side {
                    TriggerSide::L2 => "l2",
                    TriggerSide::R2 => "r2",
                };
                let _ = writeln!(tcp_out, "OK TRIGGER {} {}", side_name, value);
                let _ = write!(
                    json_out,
                    "{{\"ok\":true,\"action\":\"trigger\",\"trigger\":\"{}\",\"value\":{},\"duration_ms\":{}}}",
                    side_name, value, duration_ms
                );
                (true, false)
            }
        }
        Command::Touch { count, points } => {
            if !pad.is_connected() {
                if let Err(rc) = pad.connect(None) {
                    let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                    return (false, false);
                }
            }
            pad.state_mut().touch_count = count;
            pad.state_mut().touches = points;
            match pad.flush_state(now_ms()) {
                Ok(()) => {
                    let _ = writeln!(tcp_out, "OK TOUCH {}", count);
                    let _ = write!(json_out, "{{\"ok\":true,\"action\":\"touch\",\"count\":{}}}", count);
                    (true, false)
                }
                Err(rc) => {
                    let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                    (false, false)
                }
            }
        }
        Command::Motion {
            gyro,
            accel,
            orientation,
        } => {
            if !pad.is_connected() {
                if let Err(rc) = pad.connect(None) {
                    let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                    return (false, false);
                }
            }
            pad.state_mut().motion.gyro = gyro;
            pad.state_mut().motion.accel = accel;
            if let Some(q) = orientation {
                pad.state_mut().motion.orientation = q;
            }
            match pad.flush_state(now_ms()) {
                Ok(()) => {
                    let _ = writeln!(tcp_out, "OK MOTION");
                    let _ = write!(json_out, "{{\"ok\":true,\"action\":\"motion\"}}");
                    (true, false)
                }
                Err(rc) => {
                    let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                    (false, false)
                }
            }
        }
        Command::State {
            buttons: mask,
            lx,
            ly,
            rx,
            ry,
            l2,
            r2,
        } => {
            if !pad.is_connected() {
                if let Err(rc) = pad.connect(None) {
                    let _ = writeln!(tcp_out, "ERR HID_CONNECT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_connect\",\"code\":{}}}", rc);
                    return (false, false);
                }
            }
            let st = pad.state_mut();
            st.buttons = mask;
            st.lx = lx;
            st.ly = ly;
            st.rx = rx;
            st.ry = ry;
            st.l2 = l2;
            st.r2 = r2;
            match pad.flush_state(now_ms()) {
                Ok(()) => {
                    let _ = writeln!(tcp_out, "OK STATE");
                    let _ = write!(json_out, "{{\"ok\":true,\"action\":\"state\"}}");
                    (true, false)
                }
                Err(rc) => {
                    let _ = writeln!(tcp_out, "ERR HID_INSERT {}", rc);
                    let _ = write!(json_out, "{{\"ok\":false,\"error\":\"hid_insert\",\"code\":{}}}", rc);
                    (false, false)
                }
            }
        }
        Command::Shutdown => {
            pad.disconnect();
            let _ = writeln!(tcp_out, "OK BYE");
            let _ = write!(json_out, "{{\"ok\":true,\"action\":\"shutdown\"}}");
            (true, true)
        }
        Command::Ping | Command::Auth(_) => (true, false),
    }
}

const MAX_MCP_BODY: usize = 8192;

/// Handle one HTTP/1.1 request over `cfd`. Returns `true` if `SHUTDOWN` was requested.
fn handle_http_request(
    cfd: c_int,
    req: HttpRequestLine<'_>,
    fw_str: &str,
    auth: &mut AuthGuard,
    pad: &mut VirtualPad,
) -> bool {
    let mut pin_buf = [0u8; 32];
    let mut pin_len = 0usize;
    let mut content_length = 0usize;
    let mut hdr_line = [0u8; 512];

    // Drain HTTP headers until empty line; capture `X-PIN` / `Authorization: Bearer` and `Content-Length`.
    for _ in 0..64 {
        let Some(n) = read_line(cfd, &mut hdr_line, pad, Some(2000)) else {
            break;
        };
        if n == 0 {
            break;
        }
        if let Ok(line) = core::str::from_utf8(&hdr_line[..n]) {
            if let Some(val) = parse_pin_header(line) {
                let bytes = val.as_bytes();
                let copy = bytes.len().min(pin_buf.len());
                pin_buf[..copy].copy_from_slice(&bytes[..copy]);
                pin_len = copy;
            } else if let Some(cl) = parse_content_length_header(line) {
                content_length = cl;
            }
        }
    }

    let route = match resolve_http_route(req) {
        Ok(r) => r,
        Err(HttpRouteError::NotFound) => {
            send_http_response(cfd, "404 Not Found", "application/json", b"{\"ok\":false,\"error\":\"not_found\"}", true);
            return false;
        }
        Err(HttpRouteError::MethodNotAllowed) => {
            send_http_response(cfd, "405 Method Not Allowed", "application/json", b"{\"ok\":false,\"error\":\"method_not_allowed\"}", true);
            return false;
        }
        Err(HttpRouteError::InvalidArgs) => {
            send_http_response(cfd, "400 Bad Request", "application/json", b"{\"ok\":false,\"error\":\"invalid_args\"}", true);
            return false;
        }
    };

    match route {
        HttpRoute::CorsPreflight => {
            send_http_response(cfd, "204 No Content", "text/plain", b"", false);
            false
        }
        HttpRoute::WebUi => {
            send_http_response(
                cfd,
                "200 OK",
                "text/html; charset=utf-8",
                WEB_UI_HTML.as_bytes(),
                req.method != HttpMethod::Head,
            );
            false
        }
        HttpRoute::Favicon => {
            send_http_response(cfd, "204 No Content", "image/x-icon", b"", false);
            false
        }
        HttpRoute::Status => {
            let mut body = StackBuf::<384>::new();
            let _ = write!(
                body,
                "{{\"ok\":true,\"version\":\"{}\",\"firmware\":\"{}\",\"connected\":{},\"user_id\":\"{:08x}\",\"handle\":\"{:08x}\",\"insert_mode\":\"{}\",\"mcp_endpoint\":\"/mcp\"}}",
                VERSION,
                fw_str,
                pad.is_connected(),
                pad.user_id(),
                pad.handle(),
                pad.insert_mode().as_str(),
            );
            send_http_response(cfd, "200 OK", "application/json", body.as_str().as_bytes(), true);
            false
        }
        HttpRoute::McpEndpoint => {
            if req.method == HttpMethod::Get || req.method == HttpMethod::Delete {
                mcp_http::handle_mcp_endpoint(cfd, req.method, "", fw_str, pad);
                return false;
            }
            // Missing auth header returns 401 without counting as a brute-force attempt.
            if pin_len == 0 {
                send_http_response(
                    cfd,
                    "401 Unauthorized",
                    "application/json",
                    b"{\"ok\":false,\"error\":\"pin_required\",\"hint\":\"Send X-PIN or Authorization: Bearer <6-digit PIN>\"}",
                    true,
                );
                return false;
            }
            match auth.verify(&pin_buf[..pin_len], now_ms()) {
                AuthOutcome::Accepted => {}
                AuthOutcome::Rejected { remaining_tries } => {
                    let mut body = StackBuf::<160>::new();
                    let _ = write!(
                        body,
                        "{{\"ok\":false,\"error\":\"auth_failed\",\"remaining_tries\":{}}}",
                        remaining_tries
                    );
                    send_http_response(cfd, "401 Unauthorized", "application/json", body.as_str().as_bytes(), true);
                    return false;
                }
                AuthOutcome::Locked { remaining_ms } => {
                    let mut body = StackBuf::<160>::new();
                    let _ = write!(
                        body,
                        "{{\"ok\":false,\"error\":\"locked\",\"remaining_ms\":{}}}",
                        remaining_ms
                    );
                    send_http_response(cfd, "429 Too Many Requests", "application/json", body.as_str().as_bytes(), true);
                    return false;
                }
            }

            if content_length > MAX_MCP_BODY {
                send_http_response(
                    cfd,
                    "413 Payload Too Large",
                    "application/json",
                    b"{\"ok\":false,\"error\":\"payload_too_large\"}",
                    true,
                );
                return false;
            }

            let mut body_buf = [0u8; MAX_MCP_BODY];
            if content_length > 0 {
                let rc = unsafe {
                    shim::ps5_shim_recv_exact(cfd, body_buf.as_mut_ptr(), content_length, 3000)
                };
                if rc != 0 {
                    send_http_response(
                        cfd,
                        "408 Request Timeout",
                        "application/json",
                        b"{\"ok\":false,\"error\":\"incomplete_body\"}",
                        true,
                    );
                    return false;
                }
            }
            let body_str = core::str::from_utf8(&body_buf[..content_length]).unwrap_or("");
            mcp_http::handle_mcp_endpoint(cfd, req.method, body_str, fw_str, pad);
            false
        }
        HttpRoute::Command(cmd) => {
            if content_length > 0 && content_length <= 2048 {
                let mut discard = [0u8; 2048];
                let _ = unsafe {
                    shim::ps5_shim_recv_exact(cfd, discard.as_mut_ptr(), content_length, 1000)
                };
            }
            if pin_len == 0 {
                send_http_response(
                    cfd,
                    "401 Unauthorized",
                    "application/json",
                    b"{\"ok\":false,\"error\":\"pin_required\",\"hint\":\"Informe o PIN de 6 digitos no campo PIN ou header X-PIN\"}",
                    true,
                );
                return false;
            }
            match auth.verify(&pin_buf[..pin_len], now_ms()) {
                AuthOutcome::Accepted => {}
                AuthOutcome::Rejected { remaining_tries } => {
                    let mut body = StackBuf::<160>::new();
                    let _ = write!(
                        body,
                        "{{\"ok\":false,\"error\":\"auth_failed\",\"remaining_tries\":{}}}",
                        remaining_tries
                    );
                    send_http_response(cfd, "401 Unauthorized", "application/json", body.as_str().as_bytes(), true);
                    return false;
                }
                AuthOutcome::Locked { remaining_ms } => {
                    let mut body = StackBuf::<160>::new();
                    let _ = write!(
                        body,
                        "{{\"ok\":false,\"error\":\"locked\",\"remaining_ms\":{}}}",
                        remaining_ms
                    );
                    send_http_response(cfd, "429 Too Many Requests", "application/json", body.as_str().as_bytes(), true);
                    return false;
                }
            }

            let mut tcp_out = StackBuf::<384>::new();
            let mut json_out = StackBuf::<512>::new();
            let (ok, shutdown) = execute_pad_command(cmd, pad, &mut tcp_out, &mut json_out);
            let status = if ok { "200 OK" } else { "500 Internal Server Error" };
            send_http_response(cfd, status, "application/json", json_out.as_str().as_bytes(), true);
            shutdown
        }
    }
}

/// Returns `true` if `SHUTDOWN` was requested.
fn handle_client(
    cfd: c_int,
    fw_str: &str,
    auth: &mut AuthGuard,
    pad: &mut VirtualPad,
) -> bool {
    let mut authed = false;
    let mut first_line = true;
    let mut line_buf = [0u8; 512];
    let mut tcp_out = StackBuf::<384>::new();
    let mut json_out = StackBuf::<512>::new();

    while let Some(n) = read_line(
        cfd,
        &mut line_buf,
        pad,
        if first_line { Some(250) } else { Some(15_000) },
    ) {
        tcp_out.clear();
        let line = match core::str::from_utf8(&line_buf[..n]) {
            Ok(s) => s,
            Err(_) => {
                if !send_line(cfd, "ERR INVALID_UTF8\n") {
                    break;
                }
                continue;
            }
        };

        if first_line {
            first_line = false;
            if let Some(http_req) = parse_http_request_line(line) {
                return handle_http_request(cfd, http_req, fw_str, auth, pad);
            }
        }

        let cmd = match parse_command(line) {
            Ok(c) => c,
            Err(ParseError::Empty) => continue,
            Err(ParseError::UnknownCommand) => {
                if !send_line(cfd, "ERR UNKNOWN_CMD\n") {
                    break;
                }
                continue;
            }
            Err(ParseError::InvalidArgs) => {
                if !send_line(cfd, "ERR INVALID_ARGS\n") {
                    break;
                }
                continue;
            }
        };

        match cmd {
            Command::Ping => {
                let _ = writeln!(
                    tcp_out,
                    "OK {} {} connected={} user_id={:08x} handle={:08x}",
                    VERSION,
                    fw_str,
                    u8::from(pad.is_connected()),
                    pad.user_id(),
                    pad.handle(),
                );
                if !send_line(cfd, tcp_out.as_str()) {
                    break;
                }
                continue;
            }
            Command::Auth(pin_str) => {
                match auth.verify(pin_str.as_bytes(), now_ms()) {
                    AuthOutcome::Accepted => {
                        authed = true;
                        let _ = writeln!(tcp_out, "OK AUTH");
                    }
                    AuthOutcome::Rejected { remaining_tries } => {
                        authed = false;
                        let _ = writeln!(tcp_out, "ERR AUTH_FAILED {}", remaining_tries);
                    }
                    AuthOutcome::Locked { remaining_ms } => {
                        authed = false;
                        let _ = writeln!(tcp_out, "ERR LOCKED {}", remaining_ms);
                    }
                }
                if !send_line(cfd, tcp_out.as_str()) {
                    break;
                }
                continue;
            }
            _ => {}
        }

        if !authed {
            if !send_line(cfd, "ERR UNAUTHORIZED\n") {
                break;
            }
            continue;
        }

        let (_, shutdown) = execute_pad_command(cmd, pad, &mut tcp_out, &mut json_out);
        if !send_line(cfd, tcp_out.as_str()) {
            break;
        }
        if shutdown {
            return true;
        }
    }

    false
}

#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn main(argc: c_int, argv: *const *const c_char, _envp: *const *const c_char) -> c_int {
    unsafe {
        shim::ps5_shim_install_signals();
        shim::ps5_shim_replace_previous();
    }

    let (port, quiet) = parse_args(argc, argv);
    let pin = load_or_create_pin();
    let mut auth = AuthGuard::new(pin);

    let mut fw_buf = [0u8; 64];
    let fw_len = unsafe { shim::ps5_shim_fw_string(fw_buf.as_mut_ptr().cast(), fw_buf.len()) };
    let fw_str = core::str::from_utf8(&fw_buf[..fw_len]).unwrap_or("PS5");

    let listen_fd = unsafe { shim::ps5_shim_tcp_listen(port) };
    if listen_fd < 0 {
        if !quiet {
            let mut msg = StackBuf::<160>::new();
            let _ = write!(msg, "ps5-inputd v{}: erro ao abrir porta {}", VERSION, port);
            let _ = ps5_platform::notify(msg.as_str());
        }
        return 1;
    }

    if !quiet {
        let pin_str = core::str::from_utf8(&pin).unwrap_or("------");
        let mut toast = StackBuf::<192>::new();
        let _ = write!(
            toast,
            "ps5-inputd v{}\nMCP: :{} /mcp | PIN: {}",
            VERSION, port, pin_str
        );
        let _ = ps5_platform::notify(toast.as_str());
    }

    let mut pad = VirtualPad::new();

    while unsafe { shim::ps5_shim_stop_requested() == 0 } {
        enforce_deadman(&mut pad);

        let ready = unsafe { shim::ps5_shim_poll_read(listen_fd, 500) };
        if ready <= 0 {
            continue;
        }
        let cfd = unsafe { shim::ps5_shim_accept(listen_fd) };
        if cfd < 0 {
            continue;
        }
        let should_shutdown = handle_client(cfd, fw_str, &mut auth, &mut pad);
        unsafe { ps5_sys::close(cfd) };
        if should_shutdown {
            break;
        }
    }

    pad.disconnect();
    unsafe { ps5_sys::close(listen_fd) };
    0
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    extern "C" {
        fn abort() -> !;
    }
    unsafe { abort() }
}
