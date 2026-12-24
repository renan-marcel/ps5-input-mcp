//! Route mapper for `ps5-inputd` HTTP endpoints (`/`, `/mcp`, `/api/*`),
//! delegating HTTP/1.1 parsing and headers to `ps5-mcp-core::http`.

pub use ps5_mcp_core::http::{
    parse_content_length_header, parse_header_value, parse_http_request_line, parse_pin_header,
    query_param, HttpMethod, HttpRequestLine,
};

use ps5_mcp_core::http::decode_query_value;

use crate::command::{Command, StickSide, TriggerSide};
use crate::pad::{parse_button_combo, TouchPoint, TOUCH_MAX_X, TOUCH_MAX_Y};
use crate::{DEFAULT_HOLD_MS, MAX_HOLD_MS, MIN_HOLD_MS};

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
            let btn = decode_query_value(raw, &mut dec, true);
            let mask = parse_button_combo(btn).ok_or(HttpRouteError::InvalidArgs)?;
            let hold_ms = parse_hold(req.query, "hold_ms", DEFAULT_HOLD_MS, false)?;
            Ok(HttpRoute::Command(Command::Press { mask, hold_ms }))
        }
        (HttpMethod::Post, "/api/hold") => {
            let raw = query_param(req.query, "button").ok_or(HttpRouteError::InvalidArgs)?;
            let mut dec = [0u8; 96];
            let btn = decode_query_value(raw, &mut dec, true);
            let mask = parse_button_combo(btn).ok_or(HttpRouteError::InvalidArgs)?;
            Ok(HttpRoute::Command(Command::Hold { mask }))
        }
        (HttpMethod::Post, "/api/release") => {
            let mask = match query_param(req.query, "button") {
                None | Some("") => None,
                Some(raw) => {
                    let mut dec = [0u8; 96];
                    let btn = decode_query_value(raw, &mut dec, true);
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
            let buttons = parse_u32_hex(query_param(req.query, "mask").unwrap_or("0"))
                .ok_or(HttpRouteError::InvalidArgs)?;
            let lx: u8 = query_param(req.query, "lx").unwrap_or("128").parse().map_err(|_| HttpRouteError::InvalidArgs)?;
            let ly: u8 = query_param(req.query, "ly").unwrap_or("128").parse().map_err(|_| HttpRouteError::InvalidArgs)?;
            let rx: u8 = query_param(req.query, "rx").unwrap_or("128").parse().map_err(|_| HttpRouteError::InvalidArgs)?;
            let ry: u8 = query_param(req.query, "ry").unwrap_or("128").parse().map_err(|_| HttpRouteError::InvalidArgs)?;
            let l2: u8 = query_param(req.query, "l2").unwrap_or("0").parse().map_err(|_| HttpRouteError::InvalidArgs)?;
            let r2: u8 = query_param(req.query, "r2").unwrap_or("0").parse().map_err(|_| HttpRouteError::InvalidArgs)?;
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
        let req = parse_http_request_line("POST /api/press?button=CROSS%2BL1&hold_ms=120 HTTP/1.1").unwrap();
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
        assert_eq!(parse_pin_header("Authorization: Bearer 654321"), Some("654321"));
        assert_eq!(parse_pin_header("X-PIN: 654321"), Some("654321"));
        assert_eq!(resolve_http_route(parse_http_request_line("GET / HTTP/1.1").unwrap()), Ok(HttpRoute::WebUi));
        assert_eq!(resolve_http_route(parse_http_request_line("GET /favicon.ico HTTP/1.1").unwrap()), Ok(HttpRoute::Favicon));
        assert_eq!(resolve_http_route(parse_http_request_line("POST /mcp HTTP/1.1").unwrap()), Ok(HttpRoute::McpEndpoint));
    }
}
