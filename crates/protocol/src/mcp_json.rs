//! DualSense MCP tool catalog and argument decoder built on `ps5-mcp-core::json`
//! and `ps5-mcp-core::mcp`.

pub use ps5_mcp_core::json::JsonArrayIter;
pub use ps5_mcp_core::mcp::{
    negotiate_protocol_version, parse_jsonrpc_envelope, JsonRpcEnvelope, MCP_PROTOCOL_LATEST,
    MCP_PROTOCOL_PREV,
};

use ps5_mcp_core::json::{
    json_get_bool, json_get_f32, json_get_i64, json_get_raw, json_get_str, parse_f32_array,
};

use crate::command::{Command, StickSide, TriggerSide};
use crate::pad::{parse_button_combo, TouchPoint, TOUCH_MAX_X, TOUCH_MAX_Y};
use crate::{DEFAULT_HOLD_MS, MAX_HOLD_MS, MIN_HOLD_MS};

pub const MCP_INSTRUCTIONS: &str = "Control a jailbroken PlayStation 5 directly via a native virtual DualSense controller (/dev/hid) served by ps5-inputd (Rust no_std on ps5-mcp-core + PS5_PayloadSDK). SECURITY GUARDRAIL: ps5-inputd locks out for 30 seconds after 5 wrong PIN attempts. Never guess or brute-force X-PIN / Authorization Bearer PIN; if auth fails, stop and ask the user to verify the 6-digit PIN from the PS5 notification or /data/ps5-input-mcp/pin.txt.";

/// Static JSON array of all 11 MCP tools executed directly on the PS5.
pub const MCP_TOOLS_JSON: &str = r#"[
{"name":"ps5_input_status","description":"Check ps5-inputd health, firmware version, virtual DualSense connection state, and optional /dev/hid PROBE.","annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"inputSchema":{"type":"object","properties":{"run_probe":{"type":"boolean","default":false,"description":"Also probe /dev/hid openability and default /user/home user ID."}}}},
{"name":"ps5_input_connect","description":"Attach the native virtual DualSense controller via /dev/hid bound directly to the signed-in user (no user-picker popup).","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"inputSchema":{"type":"object","properties":{"user_id":{"type":"string","description":"Optional hex user ID override (e.g. '10000000'). Omit to auto-detect from /user/home."}}}},
{"name":"ps5_input_disconnect","description":"Reset inputs to neutral and remove the virtual DualSense controller from /dev/hid.","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"inputSchema":{"type":"object","properties":{}}},
{"name":"ps5_press","description":"Press and release a DualSense button or '+' combo (e.g. 'CROSS', 'L1+R1', 'UP', 'OPTIONS', 'PS', 'TOUCHPAD').","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"inputSchema":{"type":"object","required":["button"],"properties":{"button":{"type":"string","description":"Button or '+' combo: CROSS, CIRCLE, SQUARE, TRIANGLE, UP, DOWN, LEFT, RIGHT, L1, R1, L2, R2, L3, R3, OPTIONS, CREATE, PS, TOUCHPAD."},"hold_ms":{"type":"integer","default":80,"minimum":10,"maximum":10000},"repeat":{"type":"integer","default":1,"minimum":1,"maximum":30},"interval_ms":{"type":"integer","default":120,"minimum":0,"maximum":5000}}}},
{"name":"ps5_hold","description":"Hold one or more DualSense buttons down until ps5_release is called (30s deadman safety auto-release).","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"inputSchema":{"type":"object","required":["button"],"properties":{"button":{"type":"string","description":"Button or '+' combo to hold."}}}},
{"name":"ps5_release","description":"Release specific held buttons, or reset the entire virtual DualSense to neutral when 'button' is omitted.","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"inputSchema":{"type":"object","properties":{"button":{"type":"string","description":"Optional specific button/combo to release. Omit to reset all inputs to neutral."}}}},
{"name":"ps5_stick","description":"Move left or right analog stick in normalized [-1.0, 1.0]. Automatically re-centers if duration_ms > 0.","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"inputSchema":{"type":"object","required":["stick","x","y"],"properties":{"stick":{"type":"string","enum":["left","right"]},"x":{"type":"number","minimum":-1.0,"maximum":1.0},"y":{"type":"number","minimum":-1.0,"maximum":1.0},"duration_ms":{"type":"integer","default":0,"minimum":0,"maximum":10000}}}},
{"name":"ps5_trigger","description":"Pull analog trigger l2 or r2 in [0.0, 1.0]. Releases automatically if duration_ms > 0.","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"inputSchema":{"type":"object","required":["trigger","value"],"properties":{"trigger":{"type":"string","enum":["l2","r2"]},"value":{"type":"number","minimum":0.0,"maximum":1.0},"duration_ms":{"type":"integer","default":0,"minimum":0,"maximum":10000}}}},
{"name":"ps5_touch","description":"Interact with the DualSense capacitive touchpad (1920x1080): tap, swipe, set, or release.","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"inputSchema":{"type":"object","properties":{"mode":{"type":"string","enum":["tap","swipe","set","release"],"default":"tap"},"x":{"type":"integer","minimum":0,"maximum":1919,"default":960},"y":{"type":"integer","minimum":0,"maximum":1079,"default":540},"end_x":{"type":"integer","minimum":0,"maximum":1919},"end_y":{"type":"integer","minimum":0,"maximum":1079},"duration_ms":{"type":"integer","default":120,"minimum":10,"maximum":5000},"steps":{"type":"integer","default":10,"minimum":2,"maximum":60},"finger_id":{"type":"integer","default":1,"minimum":0,"maximum":127}}}},
{"name":"ps5_motion","description":"Set DualSense IMU motion sensors (gyro rad/s, accel g, optional quaternion orientation) or reset to rest.","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"inputSchema":{"type":"object","properties":{"rest":{"type":"boolean","default":false},"gyro":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"accel":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"orientation":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4}}}},
{"name":"ps5_play_macro","description":"Execute an ordered sequence of input steps (press, hold, release, stick, trigger, touch, wait) directly inside the PS5 with minimal jitter.","annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"inputSchema":{"type":"object","required":["steps"],"properties":{"steps":{"type":"array","minItems":1,"maxItems":64,"items":{"type":"object","required":["action"],"properties":{"action":{"type":"string","enum":["press","hold","release","stick","trigger","touch","wait"]},"button":{"type":"string"},"hold_ms":{"type":"integer"},"duration_ms":{"type":"integer"},"ms":{"type":"integer"},"stick":{"type":"string","enum":["left","right"]},"x":{"type":"number"},"y":{"type":"number"},"trigger":{"type":"string","enum":["l2","r2"]},"value":{"type":"number"}}}},"release_at_end":{"type":"boolean","default":true}}}}
]"#;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum McpToolCall<'a> {
    Status { run_probe: bool },
    Command(Command<'static>),
    PressRepeat {
        mask: u32,
        hold_ms: u32,
        repeat: u32,
        interval_ms: u32,
    },
    TouchTap {
        finger_id: u8,
        x: u16,
        y: u16,
        duration_ms: u32,
    },
    TouchSwipe {
        finger_id: u8,
        x: u16,
        y: u16,
        end_x: u16,
        end_y: u16,
        duration_ms: u32,
        steps: u32,
    },
    PlayMacro {
        steps_array_raw: &'a str,
        release_at_end: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MacroStep {
    Wait(u32),
    Command(Command<'static>),
    TouchTap { x: u16, y: u16, duration_ms: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpParseError {
    UnknownTool,
    InvalidArgs(&'static str),
}

fn parse_u32_hex(s: &str) -> Option<u32> {
    let trimmed = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(trimmed, 16).ok()
}

fn axis_f32_to_milli(v: f32) -> Result<i16, McpParseError> {
    if !(-1.0..=1.0).contains(&v) {
        return Err(McpParseError::InvalidArgs("stick axis must be in [-1.0, 1.0]"));
    }
    let scaled = if v >= 0.0 {
        (v * 1000.0 + 0.5) as i32
    } else {
        (v * 1000.0 - 0.5) as i32
    };
    Ok(scaled.clamp(-1000, 1000) as i16)
}

fn parse_duration(args: &str, key: &str, default_val: u32, allow_zero: bool) -> Result<u32, McpParseError> {
    match json_get_raw(args, key) {
        None | Some("null") => Ok(default_val),
        Some(_) => {
            let v = json_get_i64(args, key).ok_or(McpParseError::InvalidArgs("invalid duration"))?;
            if allow_zero && v == 0 {
                return Ok(0);
            }
            if v < MIN_HOLD_MS as i64 || v > MAX_HOLD_MS as i64 {
                return Err(McpParseError::InvalidArgs("duration out of range (10..10000 ms)"));
            }
            Ok(v as u32)
        }
    }
}

/// Decode a tool name + raw JSON arguments string into a concrete [`McpToolCall`].
pub fn parse_tool_arguments<'a>(name: &str, args: &'a str) -> Result<McpToolCall<'a>, McpParseError> {
    match name {
        "ps5_input_status" => Ok(McpToolCall::Status {
            run_probe: json_get_bool(args, "run_probe").unwrap_or(false),
        }),
        "ps5_input_connect" => {
            let user_id = match json_get_str(args, "user_id") {
                None | Some("") => None,
                Some(hex) => Some(
                    parse_u32_hex(hex.trim())
                        .ok_or(McpParseError::InvalidArgs("invalid hex user_id"))?,
                ),
            };
            Ok(McpToolCall::Command(Command::Connect { user_id }))
        }
        "ps5_input_disconnect" => Ok(McpToolCall::Command(Command::Disconnect)),
        "ps5_press" => {
            let btn = json_get_str(args, "button")
                .ok_or(McpParseError::InvalidArgs("missing required 'button'"))?;
            let mask = parse_button_combo(btn)
                .ok_or(McpParseError::InvalidArgs("invalid button or combo"))?;
            let hold_ms = parse_duration(args, "hold_ms", DEFAULT_HOLD_MS, false)?;
            let repeat = json_get_i64(args, "repeat").unwrap_or(1).clamp(1, 30) as u32;
            let interval_ms = json_get_i64(args, "interval_ms").unwrap_or(120).clamp(0, 5000) as u32;
            Ok(McpToolCall::PressRepeat {
                mask,
                hold_ms,
                repeat,
                interval_ms,
            })
        }
        "ps5_hold" => {
            let btn = json_get_str(args, "button")
                .ok_or(McpParseError::InvalidArgs("missing required 'button'"))?;
            let mask = parse_button_combo(btn)
                .ok_or(McpParseError::InvalidArgs("invalid button or combo"))?;
            Ok(McpToolCall::Command(Command::Hold { mask }))
        }
        "ps5_release" => {
            let mask = match json_get_str(args, "button") {
                None | Some("") => None,
                Some(btn) if btn.trim().eq_ignore_ascii_case("ALL") => None,
                Some(btn) => Some(
                    parse_button_combo(btn)
                        .ok_or(McpParseError::InvalidArgs("invalid button or combo"))?,
                ),
            };
            Ok(McpToolCall::Command(Command::Release { mask }))
        }
        "ps5_stick" => {
            let side_str = json_get_str(args, "stick")
                .ok_or(McpParseError::InvalidArgs("missing required 'stick'"))?;
            let side = if side_str.eq_ignore_ascii_case("left") {
                StickSide::Left
            } else if side_str.eq_ignore_ascii_case("right") {
                StickSide::Right
            } else {
                return Err(McpParseError::InvalidArgs("stick must be 'left' or 'right'"));
            };
            let x = json_get_f32(args, "x")
                .ok_or(McpParseError::InvalidArgs("missing required 'x'"))?;
            let y = json_get_f32(args, "y")
                .ok_or(McpParseError::InvalidArgs("missing required 'y'"))?;
            let duration_ms = parse_duration(args, "duration_ms", 0, true)?;
            Ok(McpToolCall::Command(Command::Stick {
                side,
                x_milli: axis_f32_to_milli(x)?,
                y_milli: axis_f32_to_milli(y)?,
                duration_ms,
            }))
        }
        "ps5_trigger" => {
            let side_str = json_get_str(args, "trigger")
                .ok_or(McpParseError::InvalidArgs("missing required 'trigger'"))?;
            let side = if side_str.eq_ignore_ascii_case("l2") {
                TriggerSide::L2
            } else if side_str.eq_ignore_ascii_case("r2") {
                TriggerSide::R2
            } else {
                return Err(McpParseError::InvalidArgs("trigger must be 'l2' or 'r2'"));
            };
            let val_f = json_get_f32(args, "value")
                .ok_or(McpParseError::InvalidArgs("missing required 'value'"))?;
            if !(0.0..=1.0).contains(&val_f) {
                return Err(McpParseError::InvalidArgs("value must be in [0.0, 1.0]"));
            }
            let value = ((val_f * 255.0 + 0.5) as i32).clamp(0, 255) as u8;
            let duration_ms = parse_duration(args, "duration_ms", 0, true)?;
            Ok(McpToolCall::Command(Command::Trigger {
                side,
                value,
                duration_ms,
            }))
        }
        "ps5_touch" => {
            let mode = json_get_str(args, "mode").unwrap_or("tap");
            let x = json_get_i64(args, "x").unwrap_or(960);
            let y = json_get_i64(args, "y").unwrap_or(540);
            if !(0..=TOUCH_MAX_X as i64).contains(&x) || !(0..=TOUCH_MAX_Y as i64).contains(&y) {
                return Err(McpParseError::InvalidArgs("touch x/y out of 1920x1080 bounds"));
            }
            let finger_id = json_get_i64(args, "finger_id").unwrap_or(1).clamp(0, 127) as u8;
            let duration_ms = json_get_i64(args, "duration_ms").unwrap_or(120).clamp(10, 5000) as u32;

            if mode.eq_ignore_ascii_case("release") {
                Ok(McpToolCall::Command(Command::Touch {
                    count: 0,
                    points: [TouchPoint::default(); 2],
                }))
            } else if mode.eq_ignore_ascii_case("set") {
                Ok(McpToolCall::Command(Command::Touch {
                    count: 1,
                    points: [
                        TouchPoint { id: finger_id, x: x as u16, y: y as u16 },
                        TouchPoint::default(),
                    ],
                }))
            } else if mode.eq_ignore_ascii_case("tap") {
                Ok(McpToolCall::TouchTap {
                    finger_id,
                    x: x as u16,
                    y: y as u16,
                    duration_ms,
                })
            } else if mode.eq_ignore_ascii_case("swipe") {
                let end_x = json_get_i64(args, "end_x").unwrap_or(x);
                let end_y = json_get_i64(args, "end_y").unwrap_or(y);
                if !(0..=TOUCH_MAX_X as i64).contains(&end_x) || !(0..=TOUCH_MAX_Y as i64).contains(&end_y) {
                    return Err(McpParseError::InvalidArgs("swipe end_x/end_y out of bounds"));
                }
                let steps = json_get_i64(args, "steps").unwrap_or(10).clamp(2, 60) as u32;
                Ok(McpToolCall::TouchSwipe {
                    finger_id,
                    x: x as u16,
                    y: y as u16,
                    end_x: end_x as u16,
                    end_y: end_y as u16,
                    duration_ms,
                    steps,
                })
            } else {
                Err(McpParseError::InvalidArgs("unknown touch mode"))
            }
        }
        "ps5_motion" => {
            if json_get_bool(args, "rest").unwrap_or(false) {
                return Ok(McpToolCall::Command(Command::Motion {
                    gyro: [0.0, 0.0, 0.0],
                    accel: [0.0, 1.0, 0.0],
                    orientation: Some([0.0, 0.0, 0.0, 1.0]),
                }));
            }
            let gyro = match json_get_raw(args, "gyro") {
                None | Some("null") => [0.0, 0.0, 0.0],
                Some(raw) => parse_f32_array::<3>(raw)
                    .ok_or(McpParseError::InvalidArgs("gyro must be [x,y,z]"))?,
            };
            let accel = match json_get_raw(args, "accel") {
                None | Some("null") => [0.0, 1.0, 0.0],
                Some(raw) => parse_f32_array::<3>(raw)
                    .ok_or(McpParseError::InvalidArgs("accel must be [x,y,z]"))?,
            };
            let orientation = match json_get_raw(args, "orientation") {
                None | Some("null") => None,
                Some(raw) => Some(
                    parse_f32_array::<4>(raw)
                        .ok_or(McpParseError::InvalidArgs("orientation must be [x,y,z,w]"))?,
                ),
            };
            Ok(McpToolCall::Command(Command::Motion {
                gyro,
                accel,
                orientation,
            }))
        }
        "ps5_play_macro" => {
            let steps_array_raw = json_get_raw(args, "steps")
                .ok_or(McpParseError::InvalidArgs("missing required 'steps' array"))?;
            if JsonArrayIter::new(steps_array_raw).is_none() {
                return Err(McpParseError::InvalidArgs("'steps' must be a JSON array"));
            }
            let release_at_end = json_get_bool(args, "release_at_end").unwrap_or(true);
            Ok(McpToolCall::PlayMacro {
                steps_array_raw,
                release_at_end,
            })
        }
        _ => Err(McpParseError::UnknownTool),
    }
}

pub fn parse_macro_step(step_obj: &str) -> Result<MacroStep, McpParseError> {
    let action = json_get_str(step_obj, "action")
        .ok_or(McpParseError::InvalidArgs("macro step missing 'action'"))?;

    if action.eq_ignore_ascii_case("wait") {
        let ms = json_get_i64(step_obj, "ms")
            .or_else(|| json_get_i64(step_obj, "duration_ms"))
            .ok_or(McpParseError::InvalidArgs("wait step requires 'ms'"))?
            .clamp(0, 10_000) as u32;
        return Ok(MacroStep::Wait(ms));
    }
    if action.eq_ignore_ascii_case("press") {
        let btn = json_get_str(step_obj, "button")
            .ok_or(McpParseError::InvalidArgs("press step requires 'button'"))?;
        let mask = parse_button_combo(btn)
            .ok_or(McpParseError::InvalidArgs("invalid button in macro"))?;
        let hold_ms = parse_duration(step_obj, "hold_ms", DEFAULT_HOLD_MS, false)?;
        return Ok(MacroStep::Command(Command::Press { mask, hold_ms }));
    }
    if action.eq_ignore_ascii_case("hold") {
        let btn = json_get_str(step_obj, "button")
            .ok_or(McpParseError::InvalidArgs("hold step requires 'button'"))?;
        let mask = parse_button_combo(btn)
            .ok_or(McpParseError::InvalidArgs("invalid button in macro"))?;
        return Ok(MacroStep::Command(Command::Hold { mask }));
    }
    if action.eq_ignore_ascii_case("release") {
        let mask = match json_get_str(step_obj, "button") {
            None | Some("") => None,
            Some(b) if b.trim().eq_ignore_ascii_case("ALL") => None,
            Some(b) => Some(
                parse_button_combo(b)
                    .ok_or(McpParseError::InvalidArgs("invalid button in release step"))?,
            ),
        };
        return Ok(MacroStep::Command(Command::Release { mask }));
    }
    if action.eq_ignore_ascii_case("stick") {
        let side_str = json_get_str(step_obj, "stick")
            .ok_or(McpParseError::InvalidArgs("stick step requires 'stick'"))?;
        let side = if side_str.eq_ignore_ascii_case("left") {
            StickSide::Left
        } else if side_str.eq_ignore_ascii_case("right") {
            StickSide::Right
        } else {
            return Err(McpParseError::InvalidArgs("invalid stick side"));
        };
        let x = json_get_f32(step_obj, "x")
            .ok_or(McpParseError::InvalidArgs("stick step requires 'x'"))?;
        let y = json_get_f32(step_obj, "y")
            .ok_or(McpParseError::InvalidArgs("stick step requires 'y'"))?;
        let duration_ms = parse_duration(step_obj, "duration_ms", 0, true)?;
        return Ok(MacroStep::Command(Command::Stick {
            side,
            x_milli: axis_f32_to_milli(x)?,
            y_milli: axis_f32_to_milli(y)?,
            duration_ms,
        }));
    }
    if action.eq_ignore_ascii_case("trigger") {
        let side_str = json_get_str(step_obj, "trigger")
            .ok_or(McpParseError::InvalidArgs("trigger step requires 'trigger'"))?;
        let side = if side_str.eq_ignore_ascii_case("l2") {
            TriggerSide::L2
        } else if side_str.eq_ignore_ascii_case("r2") {
            TriggerSide::R2
        } else {
            return Err(McpParseError::InvalidArgs("invalid trigger side"));
        };
        let val_f = json_get_f32(step_obj, "value")
            .ok_or(McpParseError::InvalidArgs("trigger step requires 'value'"))?;
        if !(0.0..=1.0).contains(&val_f) {
            return Err(McpParseError::InvalidArgs("trigger value out of [0,1]"));
        }
        let value = ((val_f * 255.0 + 0.5) as i32).clamp(0, 255) as u8;
        let duration_ms = parse_duration(step_obj, "duration_ms", 0, true)?;
        return Ok(MacroStep::Command(Command::Trigger {
            side,
            value,
            duration_ms,
        }));
    }
    if action.eq_ignore_ascii_case("touch") {
        let x = json_get_i64(step_obj, "x").unwrap_or(960);
        let y = json_get_i64(step_obj, "y").unwrap_or(540);
        if !(0..=TOUCH_MAX_X as i64).contains(&x) || !(0..=TOUCH_MAX_Y as i64).contains(&y) {
            return Err(McpParseError::InvalidArgs("touch x/y out of bounds"));
        }
        let duration_ms = json_get_i64(step_obj, "duration_ms").unwrap_or(80).clamp(10, 5000) as u32;
        return Ok(MacroStep::TouchTap {
            x: x as u16,
            y: y as u16,
            duration_ms,
        });
    }

    Err(McpParseError::InvalidArgs("unknown macro action"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::buttons;

    #[test]
    fn parses_tool_calls_and_macros() {
        assert_eq!(
            parse_tool_arguments("ps5_press", r#"{"button":"CROSS+L1","hold_ms":120,"repeat":2}"#),
            Ok(McpToolCall::PressRepeat {
                mask: buttons::CROSS | buttons::L1,
                hold_ms: 120,
                repeat: 2,
                interval_ms: 120,
            })
        );
        assert_eq!(JsonArrayIter::new(MCP_TOOLS_JSON).unwrap().count(), 11);
    }
}
