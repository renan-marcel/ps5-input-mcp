//! Zero-allocation `#![no_std]` parser for `ps5-inputd` TCP ASCII commands.

use crate::pad::{parse_button_combo, TouchPoint};
use crate::{DEFAULT_HOLD_MS, MAX_HOLD_MS, MIN_HOLD_MS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerSide {
    L2,
    R2,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command<'a> {
    Ping,
    Probe,
    Auth(&'a str),
    Connect {
        user_id: Option<u32>,
    },
    Disconnect,
    Press {
        mask: u32,
        hold_ms: u32,
    },
    Hold {
        mask: u32,
    },
    Release {
        /// `None` means release everything (full neutral).
        mask: Option<u32>,
    },
    Stick {
        side: StickSide,
        x_milli: i16,
        y_milli: i16,
        duration_ms: u32,
    },
    Trigger {
        side: TriggerSide,
        value: u8,
        duration_ms: u32,
    },
    Touch {
        count: u8,
        points: [TouchPoint; 2],
    },
    Motion {
        gyro: [f32; 3],
        accel: [f32; 3],
        orientation: Option<[f32; 4]>,
    },
    State {
        buttons: u32,
        lx: u8,
        ly: u8,
        rx: u8,
        ry: u8,
        l2: u8,
        r2: u8,
    },
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    UnknownCommand,
    InvalidArgs,
}

fn parse_u32_hex(s: &str) -> Option<u32> {
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(trimmed, 16).ok()
}

fn parse_milli_f32(s: &str) -> Option<f32> {
    let v: i32 = s.parse().ok()?;
    Some((v as f32) / 1000.0)
}

fn parse_hold_ms(token: Option<&str>, allow_zero: bool) -> Result<u32, ParseError> {
    match token {
        None => Ok(if allow_zero { 0 } else { DEFAULT_HOLD_MS }),
        Some(s) => {
            let ms: u32 = s.parse().map_err(|_| ParseError::InvalidArgs)?;
            if allow_zero && ms == 0 {
                return Ok(0);
            }
            if !(MIN_HOLD_MS..=MAX_HOLD_MS).contains(&ms) {
                return Err(ParseError::InvalidArgs);
            }
            Ok(ms)
        }
    }
}

/// Parse one line (with or without trailing `\r\n`) into a `Command`.
pub fn parse_command(line: &str) -> Result<Command<'_>, ParseError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(ParseError::Empty);
    }

    let mut parts = line.split_ascii_whitespace();
    let verb = parts.next().ok_or(ParseError::Empty)?;

    if verb.eq_ignore_ascii_case("PING") {
        return Ok(Command::Ping);
    }
    if verb.eq_ignore_ascii_case("PROBE") {
        return Ok(Command::Probe);
    }
    if verb.eq_ignore_ascii_case("SHUTDOWN") {
        return Ok(Command::Shutdown);
    }
    if verb.eq_ignore_ascii_case("DISCONNECT") {
        return Ok(Command::Disconnect);
    }
    if verb.eq_ignore_ascii_case("AUTH") {
        let pin = parts.next().ok_or(ParseError::InvalidArgs)?;
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Auth(pin));
    }
    if verb.eq_ignore_ascii_case("CONNECT") {
        let user_id = match parts.next() {
            None => None,
            Some(tok) => Some(parse_u32_hex(tok).ok_or(ParseError::InvalidArgs)?),
        };
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Connect { user_id });
    }
    if verb.eq_ignore_ascii_case("PRESS") {
        let spec = parts.next().ok_or(ParseError::InvalidArgs)?;
        let mask = parse_button_combo(spec).ok_or(ParseError::InvalidArgs)?;
        let hold_ms = parse_hold_ms(parts.next(), false)?;
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Press { mask, hold_ms });
    }
    if verb.eq_ignore_ascii_case("HOLD") {
        let spec = parts.next().ok_or(ParseError::InvalidArgs)?;
        let mask = parse_button_combo(spec).ok_or(ParseError::InvalidArgs)?;
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Hold { mask });
    }
    if verb.eq_ignore_ascii_case("RELEASE") {
        let mask = match parts.next() {
            None => None,
            Some(spec) if spec.eq_ignore_ascii_case("ALL") => None,
            Some(spec) => Some(parse_button_combo(spec).ok_or(ParseError::InvalidArgs)?),
        };
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Release { mask });
    }
    if verb.eq_ignore_ascii_case("STICK") {
        let side_tok = parts.next().ok_or(ParseError::InvalidArgs)?;
        let side = if side_tok.eq_ignore_ascii_case("LEFT") || side_tok.eq_ignore_ascii_case("L") {
            StickSide::Left
        } else if side_tok.eq_ignore_ascii_case("RIGHT") || side_tok.eq_ignore_ascii_case("R") {
            StickSide::Right
        } else {
            return Err(ParseError::InvalidArgs);
        };
        let x_milli: i16 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        let y_milli: i16 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        if !(-1000..=1000).contains(&x_milli) || !(-1000..=1000).contains(&y_milli) {
            return Err(ParseError::InvalidArgs);
        }
        let duration_ms = parse_hold_ms(parts.next(), true)?;
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Stick {
            side,
            x_milli,
            y_milli,
            duration_ms,
        });
    }
    if verb.eq_ignore_ascii_case("TRIGGER") {
        let side_tok = parts.next().ok_or(ParseError::InvalidArgs)?;
        let side = if side_tok.eq_ignore_ascii_case("L2") {
            TriggerSide::L2
        } else if side_tok.eq_ignore_ascii_case("R2") {
            TriggerSide::R2
        } else {
            return Err(ParseError::InvalidArgs);
        };
        let value: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        let duration_ms = parse_hold_ms(parts.next(), true)?;
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Trigger {
            side,
            value,
            duration_ms,
        });
    }
    if verb.eq_ignore_ascii_case("TOUCH") {
        let count: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        if count > 2 {
            return Err(ParseError::InvalidArgs);
        }
        let mut points = [TouchPoint::default(); 2];
        for point in points.iter_mut().take(count as usize) {
            let id: u8 = parts
                .next()
                .ok_or(ParseError::InvalidArgs)?
                .parse()
                .map_err(|_| ParseError::InvalidArgs)?;
            let x: u16 = parts
                .next()
                .ok_or(ParseError::InvalidArgs)?
                .parse()
                .map_err(|_| ParseError::InvalidArgs)?;
            let y: u16 = parts
                .next()
                .ok_or(ParseError::InvalidArgs)?
                .parse()
                .map_err(|_| ParseError::InvalidArgs)?;
            if x > crate::pad::TOUCH_MAX_X || y > crate::pad::TOUCH_MAX_Y {
                return Err(ParseError::InvalidArgs);
            }
            *point = TouchPoint {
                id: id & 0x7F,
                x,
                y,
            };
        }
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Touch { count, points });
    }
    if verb.eq_ignore_ascii_case("MOTION") {
        let gx = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
            .ok_or(ParseError::InvalidArgs)?;
        let gy = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
            .ok_or(ParseError::InvalidArgs)?;
        let gz = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
            .ok_or(ParseError::InvalidArgs)?;
        let ax = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
            .ok_or(ParseError::InvalidArgs)?;
        let ay = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
            .ok_or(ParseError::InvalidArgs)?;
        let az = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
            .ok_or(ParseError::InvalidArgs)?;
        let orientation = match parts.next() {
            None => None,
            Some(q0) => {
                let qx = parse_milli_f32(q0).ok_or(ParseError::InvalidArgs)?;
                let qy = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
                    .ok_or(ParseError::InvalidArgs)?;
                let qz = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
                    .ok_or(ParseError::InvalidArgs)?;
                let qw = parse_milli_f32(parts.next().ok_or(ParseError::InvalidArgs)?)
                    .ok_or(ParseError::InvalidArgs)?;
                Some([qx, qy, qz, qw])
            }
        };
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::Motion {
            gyro: [gx, gy, gz],
            accel: [ax, ay, az],
            orientation,
        });
    }
    if verb.eq_ignore_ascii_case("STATE") {
        let buttons = parse_u32_hex(parts.next().ok_or(ParseError::InvalidArgs)?)
            .ok_or(ParseError::InvalidArgs)?;
        let lx: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        let ly: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        let rx: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        let ry: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        let l2: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        let r2: u8 = parts
            .next()
            .ok_or(ParseError::InvalidArgs)?
            .parse()
            .map_err(|_| ParseError::InvalidArgs)?;
        if parts.next().is_some() {
            return Err(ParseError::InvalidArgs);
        }
        return Ok(Command::State {
            buttons,
            lx,
            ly,
            rx,
            ry,
            l2,
            r2,
        });
    }

    Err(ParseError::UnknownCommand)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::buttons;

    #[test]
    fn parses_core_commands() {
        assert_eq!(parse_command("PING\r\n"), Ok(Command::Ping));
        assert_eq!(parse_command("AUTH 123456"), Ok(Command::Auth("123456")));
        assert_eq!(
            parse_command("CONNECT 10000000"),
            Ok(Command::Connect {
                user_id: Some(0x1000_0000)
            })
        );
        assert_eq!(
            parse_command("PRESS CROSS+L1 150"),
            Ok(Command::Press {
                mask: buttons::CROSS | buttons::L1,
                hold_ms: 150
            })
        );
        assert_eq!(
            parse_command("STICK left -500 1000 250"),
            Ok(Command::Stick {
                side: StickSide::Left,
                x_milli: -500,
                y_milli: 1000,
                duration_ms: 250
            })
        );
        assert_eq!(
            parse_command("TRIGGER r2 200 100"),
            Ok(Command::Trigger {
                side: TriggerSide::R2,
                value: 200,
                duration_ms: 100
            })
        );
        assert_eq!(
            parse_command("TOUCH 1 7 960 540"),
            Ok(Command::Touch {
                count: 1,
                points: [
                    TouchPoint {
                        id: 7,
                        x: 960,
                        y: 540
                    },
                    TouchPoint::default()
                ]
            })
        );
        assert_eq!(
            parse_command("RELEASE"),
            Ok(Command::Release { mask: None })
        );
        assert_eq!(
            parse_command("RELEASE CROSS"),
            Ok(Command::Release {
                mask: Some(buttons::CROSS)
            })
        );
    }

    #[test]
    fn rejects_out_of_bounds_args() {
        assert_eq!(
            parse_command("PRESS CROSS 999999"),
            Err(ParseError::InvalidArgs)
        );
        assert_eq!(
            parse_command("STICK left 1500 0"),
            Err(ParseError::InvalidArgs)
        );
        assert_eq!(
            parse_command("TOUCH 1 0 2000 500"),
            Err(ParseError::InvalidArgs)
        );
        assert_eq!(parse_command("BOGUS"), Err(ParseError::UnknownCommand));
    }
}
