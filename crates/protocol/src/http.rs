//! Zero-allocation `#![no_std]` HTTP/1.1 request-line, header, and route parser
//! for `ps5-inputd` (serves the Web Virtual DualSense UI + `/api/*` REST endpoints
//! on the same TCP port as the raw ASCII protocol).

use crate::command::{Command, StickSide, TriggerSide};
use crate::pad::{parse_button_combo, TouchPoint, TOUCH_MAX_X, TOUCH_MAX_Y};
use crate::{DEFAULT_HOLD_MS, MAX_HOLD_MS, MIN_HOLD_MS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Delete,
    Options,
    Head,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpRequestLine<'a> {
    pub method: HttpMethod,
    pub path: &'a str,
    pub query: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HttpRoute {
    WebUi,
    Favicon,
    Status,
    McpEndpoint,
    CorsPreflight,
    Command(Command<'static>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpRouteError {
    NotFound,
    MethodNotAllowed,
    InvalidArgs,
}

/// Detect whether the first line read from a socket is an HTTP request line
/// (e.g. `GET / HTTP/1.1` or `POST /api/press?button=CROSS HTTP/1.1`).
pub fn parse_http_request_line(line: &str) -> Option<HttpRequestLine<'_>> {
    let trimmed = line.trim();
    let mut parts = trimmed.split_ascii_whitespace();
    let method_str = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        return None;
    }
    let method = match method_str {
        "GET" => HttpMethod::Get,
        "POST" => HttpMethod::Post,
        "DELETE" => HttpMethod::Delete,
        "OPTIONS" => HttpMethod::Options,
        "HEAD" => HttpMethod::Head,
        _ => return None,
    };
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    Some(HttpRequestLine {
        method,
        path,
        query,
    })
}

/// Extract PIN from either `X-PIN: <pin>` or `Authorization: Bearer <pin>`.
pub fn parse_pin_header(line: &str) -> Option<&str> {
    if let Some(pin) = parse_header_value(line, "X-PIN") {
        return Some(pin);
    }
    if let Some(auth) = parse_header_value(line, "Authorization") {
        let mut parts = auth.split_ascii_whitespace();
        let scheme = parts.next()?;
        let token = parts.next()?;
        if scheme.eq_ignore_ascii_case("Bearer") && parts.next().is_none() {
            return Some(token);
        }
    }
    None
}

/// Extract `Content-Length` header value if present.
pub fn parse_content_length_header(line: &str) -> Option<usize> {
    parse_header_value(line, "Content-Length")?.parse::<usize>().ok()
}

/// Extract header value if `line` matches `expected_name` (ASCII case-insensitive).
pub fn parse_header_value<'a>(line: &'a str, expected_name: &str) -> Option<&'a str> {
    let (name, value) = line.split_once(':')?;
    if name.trim().eq_ignore_ascii_case(expected_name) {
        Some(value.trim())
    } else {
        None
    }
}

/// Find a query parameter by key (raw slice before percent-decoding).
pub fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    if query.is_empty() {
        return None;
    }
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decode a URL query component into a caller-supplied stack buffer.
/// Keeps literal `+` as `+` so combos like `button=CROSS+L1` work naturally
/// alongside `%2B` (`CROSS%2BL1`).
pub fn decode_query_value<'a>(raw: &str, out: &'a mut [u8]) -> &'a str {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut len = 0usize;
    while i < bytes.len() && len < out.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out[len] = (hi << 4) | lo;
                len += 1;
                i += 3;
                continue;
            }
        }
        out[len] = bytes[i];
        len += 1;
        i += 1;
    }
    core::str::from_utf8(&out[..len]).unwrap_or("")
}

fn parse_u32_hex(s: &str) -> Option<u32> {
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(trimmed, 16).ok()
}

fn parse_hold(query: &str, key: &str, default_val: u32, allow_zero: bool) -> Result<u32, HttpRouteError> {
    match query_param(query, key) {
        None | Some("") => Ok(default_val),
        Some(s) => {
            let ms: u32 = s.parse().map_err(|_| HttpRouteError::InvalidArgs)?;
            if allow_zero && ms == 0 {
                return Ok(0);
            }
            if !(MIN_HOLD_MS..=MAX_HOLD_MS).contains(&ms) {
                return Err(HttpRouteError::InvalidArgs);
            }
            Ok(ms)
        }
    }
}

fn parse_milli_param(query: &str, key: &str, default_milli: i32) -> Result<f32, HttpRouteError> {
    let v: i32 = match query_param(query, key) {
        None | Some("") => default_milli,
        Some(s) => s.parse().map_err(|_| HttpRouteError::InvalidArgs)?,
    };
    Ok((v as f32) / 1000.0)
}

/// Map an HTTP request line into an internal `HttpRoute` / `Command`.
pub fn resolve_http_route(req: HttpRequestLine<'_>) -> Result<HttpRoute, HttpRouteError> {
    if req.method == HttpMethod::Options {
        return Ok(HttpRoute::CorsPreflight);
    }

    match (req.method, req.path) {
        (HttpMethod::Get | HttpMethod::Head, "/" | "/index.html") => Ok(HttpRoute::WebUi),
        (HttpMethod::Get | HttpMethod::Head, "/favicon.ico") => Ok(HttpRoute::Favicon),
        (HttpMethod::Post | HttpMethod::Get | HttpMethod::Delete, "/mcp" | "/mcp/") => {
            Ok(HttpRoute::McpEndpoint)
        }
        (HttpMethod::Get, "/api/status") => Ok(HttpRoute::Status),
        (HttpMethod::Get, "/api/probe") => Ok(HttpRoute::Command(Command::Probe)),
        (HttpMethod::Post, "/api/connect") => {
            let user_id = match query_param(req.query, "user_id") {
                None | Some("") => None,
                Some(s) => Some(parse_u32_hex(s).ok_or(HttpRouteError::InvalidArgs)?),
            };
            Ok(HttpRoute::Command(Command::Connect { user_id }))
        }
        (HttpMethod::Post, "/api/disconnect") => Ok(HttpRoute::Command(Command::Disconnect)),
        (HttpMethod::Post, "/api/press") => {
            let raw = query_param(req.query, "button").ok_or(HttpRouteError::InvalidArgs)?;
            let mut dec = [0u8; 96];
            let btn = decode_query_value(raw, &mut dec);
            let mask = parse_button_combo(btn).ok_or(HttpRouteError::InvalidArgs)?;
            let hold_ms = parse_hold(req.query, "hold_ms", DEFAULT_HOLD_MS, false)?;
            Ok(HttpRoute::Command(Command::Press { mask, hold_ms }))
        }
        (HttpMethod::Post, "/api/hold") => {
            let raw = query_param(req.query, "button").ok_or(HttpRouteError::InvalidArgs)?;
            let mut dec = [0u8; 96];
            let btn = decode_query_value(raw, &mut dec);
            let mask = parse_button_combo(btn).ok_or(HttpRouteError::InvalidArgs)?;
            Ok(HttpRoute::Command(Command::Hold { mask }))
        }
        (HttpMethod::Post, "/api/release") => {
            let mask = match query_param(req.query, "button") {
                None | Some("") => None,
                Some(raw) => {
                    let mut dec = [0u8; 96];
                    let btn = decode_query_value(raw, &mut dec);
                    if btn.eq_ignore_ascii_case("ALL") {
                        None
                    } else {
                        Some(parse_button_combo(btn).ok_or(HttpRouteError::InvalidArgs)?)
                    }
                }
            };
            Ok(HttpRoute::Command(Command::Release { mask }))
        }
        (HttpMethod::Post, "/api/stick") => {
            let side_str = query_param(req.query, "stick").ok_or(HttpRouteError::InvalidArgs)?;
            let side = if side_str.eq_ignore_ascii_case("left") || side_str.eq_ignore_ascii_case("l") {
                StickSide::Left
            } else if side_str.eq_ignore_ascii_case("right") || side_str.eq_ignore_ascii_case("r") {
                StickSide::Right
            } else {
                return Err(HttpRouteError::InvalidArgs);
            };
            let x_milli: i16 = query_param(req.query, "x")
                .ok_or(HttpRouteError::InvalidArgs)?
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            let y_milli: i16 = query_param(req.query, "y")
                .ok_or(HttpRouteError::InvalidArgs)?
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            if !(-1000..=1000).contains(&x_milli) || !(-1000..=1000).contains(&y_milli) {
                return Err(HttpRouteError::InvalidArgs);
            }
            let duration_ms = parse_hold(req.query, "duration_ms", 0, true)?;
            Ok(HttpRoute::Command(Command::Stick {
                side,
                x_milli,
                y_milli,
                duration_ms,
            }))
        }
        (HttpMethod::Post, "/api/trigger") => {
            let side_str = query_param(req.query, "trigger").ok_or(HttpRouteError::InvalidArgs)?;
            let side = if side_str.eq_ignore_ascii_case("l2") {
                TriggerSide::L2
            } else if side_str.eq_ignore_ascii_case("r2") {
                TriggerSide::R2
            } else {
                return Err(HttpRouteError::InvalidArgs);
            };
            let value: u8 = query_param(req.query, "value")
                .ok_or(HttpRouteError::InvalidArgs)?
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            let duration_ms = parse_hold(req.query, "duration_ms", 0, true)?;
            Ok(HttpRoute::Command(Command::Trigger {
                side,
                value,
                duration_ms,
            }))
        }
        (HttpMethod::Post, "/api/touch") => {
            let count: u8 = query_param(req.query, "count")
                .ok_or(HttpRouteError::InvalidArgs)?
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            if count > 2 {
                return Err(HttpRouteError::InvalidArgs);
            }
            let mut points = [TouchPoint::default(); 2];
            if count >= 1 {
                let id1: u8 = query_param(req.query, "id1")
                    .unwrap_or("1")
                    .parse()
                    .map_err(|_| HttpRouteError::InvalidArgs)?;
                let x1: u16 = query_param(req.query, "x1")
                    .ok_or(HttpRouteError::InvalidArgs)?
                    .parse()
                    .map_err(|_| HttpRouteError::InvalidArgs)?;
                let y1: u16 = query_param(req.query, "y1")
                    .ok_or(HttpRouteError::InvalidArgs)?
                    .parse()
                    .map_err(|_| HttpRouteError::InvalidArgs)?;
                if x1 > TOUCH_MAX_X || y1 > TOUCH_MAX_Y {
                    return Err(HttpRouteError::InvalidArgs);
                }
                points[0] = TouchPoint {
                    id: id1 & 0x7F,
                    x: x1,
                    y: y1,
                };
            }
            if count == 2 {
                let id2: u8 = query_param(req.query, "id2")
                    .unwrap_or("2")
                    .parse()
                    .map_err(|_| HttpRouteError::InvalidArgs)?;
                let x2: u16 = query_param(req.query, "x2")
                    .ok_or(HttpRouteError::InvalidArgs)?
                    .parse()
                    .map_err(|_| HttpRouteError::InvalidArgs)?;
                let y2: u16 = query_param(req.query, "y2")
                    .ok_or(HttpRouteError::InvalidArgs)?
                    .parse()
                    .map_err(|_| HttpRouteError::InvalidArgs)?;
                if x2 > TOUCH_MAX_X || y2 > TOUCH_MAX_Y {
                    return Err(HttpRouteError::InvalidArgs);
                }
                points[1] = TouchPoint {
                    id: id2 & 0x7F,
                    x: x2,
                    y: y2,
                };
            }
            Ok(HttpRoute::Command(Command::Touch { count, points }))
        }
        (HttpMethod::Post, "/api/motion") => {
            let gx = parse_milli_param(req.query, "gx", 0)?;
            let gy = parse_milli_param(req.query, "gy", 0)?;
            let gz = parse_milli_param(req.query, "gz", 0)?;
            let ax = parse_milli_param(req.query, "ax", 0)?;
            let ay = parse_milli_param(req.query, "ay", 1000)?;
            let az = parse_milli_param(req.query, "az", 0)?;
            let orientation = if query_param(req.query, "qw").is_some() {
                Some([
                    parse_milli_param(req.query, "qx", 0)?,
                    parse_milli_param(req.query, "qy", 0)?,
                    parse_milli_param(req.query, "qz", 0)?,
                    parse_milli_param(req.query, "qw", 1000)?,
                ])
            } else {
                None
            };
            Ok(HttpRoute::Command(Command::Motion {
                gyro: [gx, gy, gz],
                accel: [ax, ay, az],
                orientation,
            }))
        }
        (HttpMethod::Post, "/api/state") => {
            let buttons = parse_u32_hex(
                query_param(req.query, "mask").unwrap_or("0"),
            )
            .ok_or(HttpRouteError::InvalidArgs)?;
            let lx: u8 = query_param(req.query, "lx")
                .unwrap_or("128")
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            let ly: u8 = query_param(req.query, "ly")
                .unwrap_or("128")
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            let rx: u8 = query_param(req.query, "rx")
                .unwrap_or("128")
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            let ry: u8 = query_param(req.query, "ry")
                .unwrap_or("128")
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            let l2: u8 = query_param(req.query, "l2")
                .unwrap_or("0")
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            let r2: u8 = query_param(req.query, "r2")
                .unwrap_or("0")
                .parse()
                .map_err(|_| HttpRouteError::InvalidArgs)?;
            Ok(HttpRoute::Command(Command::State {
                buttons,
                lx,
                ly,
                rx,
                ry,
                l2,
                r2,
            }))
        }
        (HttpMethod::Post, "/api/shutdown") => Ok(HttpRoute::Command(Command::Shutdown)),
        (_, p) if p.starts_with("/api/") => Err(HttpRouteError::MethodNotAllowed),
        _ => Err(HttpRouteError::NotFound),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::buttons;

    #[test]
    fn distinguishes_http_from_tcp_commands() {
        assert!(parse_http_request_line("PING").is_none());
        assert!(parse_http_request_line("AUTH 123456").is_none());
        let req = parse_http_request_line("POST /api/press?button=CROSS%2BL1&hold_ms=120 HTTP/1.1").unwrap();
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(req.path, "/api/press");
        assert_eq!(
            resolve_http_route(req),
            Ok(HttpRoute::Command(Command::Press {
                mask: buttons::CROSS | buttons::L1,
                hold_ms: 120
            }))
        );
    }

    #[test]
    fn parses_headers_and_routes() {
        assert_eq!(parse_header_value("x-pin: 654321 ", "X-PIN"), Some("654321"));
        assert_eq!(parse_header_value("Host: 127.0.0.1", "X-PIN"), None);
        assert_eq!(parse_pin_header("Authorization: Bearer 654321"), Some("654321"));
        assert_eq!(parse_pin_header("X-PIN: 654321"), Some("654321"));

        let web = parse_http_request_line("GET / HTTP/1.1").unwrap();
        assert_eq!(resolve_http_route(web), Ok(HttpRoute::WebUi));

        let fav = parse_http_request_line("GET /favicon.ico HTTP/1.1").unwrap();
        assert_eq!(resolve_http_route(fav), Ok(HttpRoute::Favicon));

        let mcp = parse_http_request_line("POST /mcp HTTP/1.1").unwrap();
        assert_eq!(resolve_http_route(mcp), Ok(HttpRoute::McpEndpoint));

        let st = parse_http_request_line("GET /api/status HTTP/1.1").unwrap();
        assert_eq!(resolve_http_route(st), Ok(HttpRoute::Status));

        let stick = parse_http_request_line("POST /api/stick?stick=left&x=-500&y=1000&duration_ms=200 HTTP/1.1").unwrap();
        assert_eq!(
            resolve_http_route(stick),
            Ok(HttpRoute::Command(Command::Stick {
                side: StickSide::Left,
                x_milli: -500,
                y_milli: 1000,
                duration_ms: 200
            }))
        );

        let bad_method = parse_http_request_line("GET /api/press?button=CROSS HTTP/1.1").unwrap();
        assert_eq!(resolve_http_route(bad_method), Err(HttpRouteError::MethodNotAllowed));
    }
}
