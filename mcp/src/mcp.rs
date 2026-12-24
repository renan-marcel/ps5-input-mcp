//! Native Rust MCP (Model Context Protocol) JSON-RPC 2.0 stdio server.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use ps5_input_protocol::pad::{parse_button_combo, TOUCH_MAX_X, TOUCH_MAX_Y};
use ps5_input_protocol::{DEFAULT_HOLD_MS, MAX_HOLD_MS, MIN_HOLD_MS, VERSION};
use serde_json::{json, Value};

use crate::client::{deploy_payload, InputSession};
use crate::config::TargetRegistry;

const SUPPORTED_PROTOCOL_VERSION: &str = "2025-03-26";

const SERVER_INSTRUCTIONS: &str = "\
Control a jailbroken PlayStation 5 via a native virtual DualSense controller (/dev/hid) \
running ps5-inputd (Rust / PS5_PayloadSDK). \
SECURITY GUARDRAIL: ps5-inputd locks out for 30 seconds after 5 failed PIN attempts. \
Never guess or brute-force PS5_INPUT_PIN; if authentication fails, stop immediately and ask the user to verify the 6-digit PIN on the TV notification or /data/ps5-input-mcp/pin.txt. \
Always prefer ps5_press / ps5_play_macro for short inputs, or call ps5_release after ps5_hold.";

pub struct McpServer {
    registry: TargetRegistry,
}

impl McpServer {
    pub fn new(registry: TargetRegistry) -> Self {
        Self { registry }
    }

    pub fn run_stdio<R: BufRead, W: Write>(&self, mut reader: R, mut writer: W) -> Result<(), String> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| format!("stdio read error: {e}"))?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let req: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    let err_resp = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("Parse error: {e}") }
                    });
                    writeln!(writer, "{err_resp}").map_err(|e| format!("stdio write error: {e}"))?;
                    writer.flush().map_err(|e| format!("stdio flush error: {e}"))?;
                    continue;
                }
            };

            if let Some(resp) = self.handle_message(&req) {
                writeln!(writer, "{resp}").map_err(|e| format!("stdio write error: {e}"))?;
                writer.flush().map_err(|e| format!("stdio flush error: {e}"))?;
            }
        }
        Ok(())
    }

    pub fn handle_message(&self, req: &Value) -> Option<Value> {
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let id = req.get("id").cloned();

        // JSON-RPC notifications have no `id` and expect no reply.
        if id.is_none() || method == "notifications/initialized" || method == "notifications/cancelled" {
            return None;
        }
        let id = id.unwrap();

        match method {
            "initialize" => {
                let client_proto = req
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(SUPPORTED_PROTOCOL_VERSION);
                let negotiated = match client_proto {
                    "2024-11-05" | "2025-03-26" => client_proto,
                    _ => SUPPORTED_PROTOCOL_VERSION,
                };
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": negotiated,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": "ps5-input-mcp",
                            "version": VERSION
                        },
                        "instructions": SERVER_INSTRUCTIONS
                    }
                }))
            }
            "ping" => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {}
            })),
            "tools/list" => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": self.tool_definitions()
                }
            })),
            "tools/call" => {
                let name = req
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                match self.dispatch_tool(name, &args) {
                    Ok(payload) => Some(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{
                                "type": "text",
                                "text": serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
                            }],
                            "isError": false
                        }
                    })),
                    Err(err_msg) => Some(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{
                                "type": "text",
                                "text": err_msg
                            }],
                            "isError": true
                        }
                    })),
                }
            }
            _ => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}")
                }
            })),
        }
    }

    fn tool_definitions(&self) -> Value {
        let target_prop = json!({
            "type": "string",
            "description": "Optional target console name when multi-console mode (PS5_TARGETS / PS5_TARGETS_FILE) is configured."
        });

        let read_ann = json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": true
        });
        let action_ann = json!({
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": false,
            "openWorldHint": true
        });
        let idem_action_ann = json!({
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": true
        });

        json!([
            {
                "name": "ps5_input_status",
                "description": "Check ps5-inputd health (PING), firmware version, virtual DualSense connection state, and optionally run PROBE (/dev/hid + default user ID check).",
                "annotations": read_ann,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "run_probe": { "type": "boolean", "default": false, "description": "Also authenticate and run PROBE to verify /dev/hid and default user ID." },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_input_deploy_payload",
                "description": "Upload ps5-inputd.elf to the PS5 elfldr (:9021) and wait until ps5-inputd responds to PING.",
                "annotations": idem_action_ann,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "payload_path": { "type": "string", "description": "Local path to ps5-inputd.elf (overrides PS5_PAYLOAD_PATH)." },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_input_connect",
                "description": "Attach the native virtual DualSense controller via /dev/hid bound directly to the signed-in user (no user-picker popup).",
                "annotations": idem_action_ann,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "user_id": { "type": "string", "description": "Optional hex user ID override (e.g. '10000000'). Omit to auto-detect from /user/home." },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_input_disconnect",
                "description": "Reset inputs to neutral and remove the virtual DualSense controller from /dev/hid.",
                "annotations": idem_action_ann,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_press",
                "description": "Press and release a DualSense button or '+' combo (e.g. 'CROSS', 'L1+R1', 'UP', 'OPTIONS', 'PS', 'TOUCHPAD').",
                "annotations": action_ann,
                "inputSchema": {
                    "type": "object",
                    "required": ["button"],
                    "properties": {
                        "button": { "type": "string", "description": "Button or '+' combo: CROSS, CIRCLE, SQUARE, TRIANGLE, UP, DOWN, LEFT, RIGHT, L1, R1, L2, R2, L3, R3, OPTIONS, CREATE, PS, TOUCHPAD." },
                        "hold_ms": { "type": "integer", "default": 80, "minimum": 10, "maximum": 10000 },
                        "repeat": { "type": "integer", "default": 1, "minimum": 1, "maximum": 30 },
                        "interval_ms": { "type": "integer", "default": 120, "minimum": 0, "maximum": 5000 },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_hold",
                "description": "Hold one or more DualSense buttons down until ps5_release is called (30s deadman safety auto-release on the PS5).",
                "annotations": action_ann,
                "inputSchema": {
                    "type": "object",
                    "required": ["button"],
                    "properties": {
                        "button": { "type": "string", "description": "Button or '+' combo to hold." },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_release",
                "description": "Release specific held buttons, or release all buttons, sticks, triggers, touch, and motion back to neutral when 'button' is omitted.",
                "annotations": idem_action_ann,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "button": { "type": "string", "description": "Optional specific button/combo to release. Omit to reset entire controller to neutral." },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_stick",
                "description": "Move the left or right analog stick with normalized coordinates x, y in [-1.0, 1.0]. If duration_ms > 0, automatically re-centers after holding.",
                "annotations": action_ann,
                "inputSchema": {
                    "type": "object",
                    "required": ["stick", "x", "y"],
                    "properties": {
                        "stick": { "type": "string", "enum": ["left", "right"] },
                        "x": { "type": "number", "minimum": -1.0, "maximum": 1.0, "description": "-1.0 (left) to 1.0 (right)." },
                        "y": { "type": "number", "minimum": -1.0, "maximum": 1.0, "description": "-1.0 (up) to 1.0 (down)." },
                        "duration_ms": { "type": "integer", "default": 0, "minimum": 0, "maximum": 10000, "description": "Hold duration before re-centering (0 = keep held until next command)." },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_trigger",
                "description": "Pull analog trigger L2 or R2 with normalized pressure in [0.0, 1.0].",
                "annotations": action_ann,
                "inputSchema": {
                    "type": "object",
                    "required": ["trigger", "value"],
                    "properties": {
                        "trigger": { "type": "string", "enum": ["l2", "r2"] },
                        "value": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                        "duration_ms": { "type": "integer", "default": 0, "minimum": 0, "maximum": 10000 },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_touch",
                "description": "Interact with the DualSense capacitive touchpad (1920x1080): tap, swipe, set contact point, or release.",
                "annotations": action_ann,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "mode": { "type": "string", "enum": ["tap", "swipe", "set", "release"], "default": "tap" },
                        "x": { "type": "integer", "minimum": 0, "maximum": 1919, "default": 960 },
                        "y": { "type": "integer", "minimum": 0, "maximum": 1079, "default": 540 },
                        "end_x": { "type": "integer", "minimum": 0, "maximum": 1919 },
                        "end_y": { "type": "integer", "minimum": 0, "maximum": 1079 },
                        "duration_ms": { "type": "integer", "default": 120, "minimum": 10, "maximum": 5000 },
                        "steps": { "type": "integer", "default": 10, "minimum": 2, "maximum": 60 },
                        "finger_id": { "type": "integer", "default": 1, "minimum": 0, "maximum": 127 },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_motion",
                "description": "Set DualSense IMU motion sensors: angular velocity gyro [x,y,z] (rad/s), acceleration accel [x,y,z] (g), and optional quaternion orientation [x,y,z,w].",
                "annotations": action_ann,
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "rest": { "type": "boolean", "default": false, "description": "Reset IMU sensors to resting orientation (0,0,0,1) and gravity (0,1,0)." },
                        "gyro": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                        "accel": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                        "orientation": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 },
                        "target": target_prop
                    }
                }
            },
            {
                "name": "ps5_play_macro",
                "description": "Execute an ordered sequence of input steps (press, hold, release, stick, trigger, touch, state, wait) over a single TCP session for deterministic menus, combos, and gameplay tests.",
                "annotations": action_ann,
                "inputSchema": {
                    "type": "object",
                    "required": ["steps"],
                    "properties": {
                        "steps": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 128,
                            "items": {
                                "type": "object",
                                "required": ["action"],
                                "properties": {
                                    "action": { "type": "string", "enum": ["press", "hold", "release", "stick", "trigger", "touch", "state", "wait"] },
                                    "button": { "type": "string" },
                                    "hold_ms": { "type": "integer" },
                                    "duration_ms": { "type": "integer" },
                                    "ms": { "type": "integer" },
                                    "stick": { "type": "string", "enum": ["left", "right"] },
                                    "x": { "type": "number" },
                                    "y": { "type": "number" },
                                    "trigger": { "type": "string", "enum": ["l2", "r2"] },
                                    "value": { "type": "number" }
                                }
                            }
                        },
                        "release_at_end": { "type": "boolean", "default": true, "description": "Send RELEASE (neutral) after the final step completes." },
                        "target": target_prop
                    }
                }
            }
        ])
    }

    fn dispatch_tool(&self, name: &str, args: &Value) -> Result<Value, String> {
        let target_arg = args.get("target").and_then(Value::as_str);
        let cfg = self.registry.resolve(target_arg)?;

        match name {
            "ps5_input_status" => {
                let run_probe = args
                    .get("run_probe")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut session = InputSession::connect(cfg, run_probe)?;
                let ping = session.send_ok("PING")?;
                let probe = if run_probe {
                    Some(session.send_ok("PROBE")?)
                } else {
                    None
                };
                Ok(json!({
                    "ok": true,
                    "host": cfg.host,
                    "port": cfg.port,
                    "target": cfg.name,
                    "multi_console": self.registry.is_multi_console(),
                    "configured_targets": self.registry.target_names(),
                    "ping": ping,
                    "probe": probe
                }))
            }
            "ps5_input_deploy_payload" => {
                let override_path = args
                    .get("payload_path")
                    .and_then(Value::as_str)
                    .map(PathBuf::from);
                let pong = deploy_payload(cfg, override_path.as_deref())?;
                Ok(json!({
                    "ok": true,
                    "host": cfg.host,
                    "elfldr_port": cfg.elfldr_port,
                    "target": cfg.name,
                    "ping": pong
                }))
            }
            "ps5_input_connect" => {
                let mut session = InputSession::connect(cfg, true)?;
                let cmd = match args.get("user_id").and_then(Value::as_str) {
                    Some(uid) if !uid.trim().is_empty() => format!("CONNECT {}", uid.trim()),
                    _ => "CONNECT".to_string(),
                };
                let resp = session.send_ok(&cmd)?;
                Ok(json!({ "ok": true, "response": resp, "target": cfg.name }))
            }
            "ps5_input_disconnect" => {
                let mut session = InputSession::connect(cfg, true)?;
                let resp = session.send_ok("DISCONNECT")?;
                Ok(json!({ "ok": true, "response": resp, "target": cfg.name }))
            }
            "ps5_press" => {
                let button = req_button(args, "button")?;
                let hold_ms = clamp_hold(args.get("hold_ms").and_then(Value::as_u64), DEFAULT_HOLD_MS)?;
                let repeat = args
                    .get("repeat")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .clamp(1, 30);
                let interval_ms = args
                    .get("interval_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(120)
                    .min(5000);

                let mut session = InputSession::connect(cfg, true)?;
                let mut last = String::new();
                for i in 0..repeat {
                    last = session.send_ok(&format!("PRESS {button} {hold_ms}"))?;
                    if i + 1 < repeat && interval_ms > 0 {
                        thread::sleep(Duration::from_millis(interval_ms));
                    }
                }
                Ok(json!({
                    "ok": true,
                    "button": button,
                    "hold_ms": hold_ms,
                    "repeat": repeat,
                    "response": last,
                    "target": cfg.name
                }))
            }
            "ps5_hold" => {
                let button = req_button(args, "button")?;
                let mut session = InputSession::connect(cfg, true)?;
                let resp = session.send_ok(&format!("HOLD {button}"))?;
                Ok(json!({ "ok": true, "button": button, "response": resp, "target": cfg.name }))
            }
            "ps5_release" => {
                let mut session = InputSession::connect(cfg, true)?;
                let cmd = match args.get("button").and_then(Value::as_str) {
                    Some(b) if !b.trim().is_empty() => {
                        validate_button(b.trim())?;
                        format!("RELEASE {}", b.trim())
                    }
                    _ => "RELEASE".to_string(),
                };
                let resp = session.send_ok(&cmd)?;
                Ok(json!({ "ok": true, "response": resp, "target": cfg.name }))
            }
            "ps5_stick" => {
                let side = args
                    .get("stick")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing required parameter 'stick' ('left' or 'right')".to_string())?;
                if side != "left" && side != "right" {
                    return Err("parameter 'stick' must be 'left' or 'right'".to_string());
                }
                let x = norm_axis(args.get("x").and_then(Value::as_f64), "x")?;
                let y = norm_axis(args.get("y").and_then(Value::as_f64), "y")?;
                let duration_ms = parse_optional_duration(args.get("duration_ms").and_then(Value::as_u64))?;

                let mut session = InputSession::connect(cfg, true)?;
                let cmd = if duration_ms > 0 {
                    format!("STICK {side} {x} {y} {duration_ms}")
                } else {
                    format!("STICK {side} {x} {y}")
                };
                let resp = session.send_ok(&cmd)?;
                Ok(json!({
                    "ok": true,
                    "stick": side,
                    "x_milli": x,
                    "y_milli": y,
                    "duration_ms": duration_ms,
                    "response": resp,
                    "target": cfg.name
                }))
            }
            "ps5_trigger" => {
                let side = args
                    .get("trigger")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing required parameter 'trigger' ('l2' or 'r2')".to_string())?;
                if side != "l2" && side != "r2" {
                    return Err("parameter 'trigger' must be 'l2' or 'r2'".to_string());
                }
                let val_f = args
                    .get("value")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "missing required parameter 'value' in [0.0, 1.0]".to_string())?;
                if !(0.0..=1.0).contains(&val_f) {
                    return Err("parameter 'value' must be between 0.0 and 1.0".to_string());
                }
                let val_u8 = (val_f * 255.0).round().clamp(0.0, 255.0) as u8;
                let duration_ms = parse_optional_duration(args.get("duration_ms").and_then(Value::as_u64))?;

                let mut session = InputSession::connect(cfg, true)?;
                let cmd = if duration_ms > 0 {
                    format!("TRIGGER {side} {val_u8} {duration_ms}")
                } else {
                    format!("TRIGGER {side} {val_u8}")
                };
                let resp = session.send_ok(&cmd)?;
                Ok(json!({
                    "ok": true,
                    "trigger": side,
                    "value": val_u8,
                    "duration_ms": duration_ms,
                    "response": resp,
                    "target": cfg.name
                }))
            }
            "ps5_touch" => {
                let mode = args.get("mode").and_then(Value::as_str).unwrap_or("tap");
                let x = args.get("x").and_then(Value::as_u64).unwrap_or(960) as u16;
                let y = args.get("y").and_then(Value::as_u64).unwrap_or(540) as u16;
                if x > TOUCH_MAX_X || y > TOUCH_MAX_Y {
                    return Err(format!("touch coordinates out of range (max {TOUCH_MAX_X}x{TOUCH_MAX_Y})"));
                }
                let finger_id = args.get("finger_id").and_then(Value::as_u64).unwrap_or(1).min(127) as u8;
                let duration_ms = args
                    .get("duration_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(120)
                    .clamp(10, 5000);

                let mut session = InputSession::connect(cfg, true)?;
                match mode {
                    "release" => {
                        let resp = session.send_ok("TOUCH 0")?;
                        Ok(json!({ "ok": true, "mode": mode, "response": resp, "target": cfg.name }))
                    }
                    "set" => {
                        let resp = session.send_ok(&format!("TOUCH 1 {finger_id} {x} {y}"))?;
                        Ok(json!({ "ok": true, "mode": mode, "x": x, "y": y, "response": resp, "target": cfg.name }))
                    }
                    "tap" => {
                        session.send_ok(&format!("TOUCH 1 {finger_id} {x} {y}"))?;
                        thread::sleep(Duration::from_millis(duration_ms));
                        let resp = session.send_ok("TOUCH 0")?;
                        Ok(json!({ "ok": true, "mode": mode, "x": x, "y": y, "duration_ms": duration_ms, "response": resp, "target": cfg.name }))
                    }
                    "swipe" => {
                        let end_x = args.get("end_x").and_then(Value::as_u64).unwrap_or(x as u64) as u16;
                        let end_y = args.get("end_y").and_then(Value::as_u64).unwrap_or(y as u64) as u16;
                        if end_x > TOUCH_MAX_X || end_y > TOUCH_MAX_Y {
                            return Err(format!("swipe end coordinates out of range (max {TOUCH_MAX_X}x{TOUCH_MAX_Y})"));
                        }
                        let steps = args.get("steps").and_then(Value::as_u64).unwrap_or(10).clamp(2, 60);
                        let step_ms = (duration_ms / steps).max(5);
                        for i in 0..=steps {
                            let t = i as f64 / steps as f64;
                            let cx = (x as f64 + (end_x as f64 - x as f64) * t).round() as u16;
                            let cy = (y as f64 + (end_y as f64 - y as f64) * t).round() as u16;
                            session.send_ok(&format!("TOUCH 1 {finger_id} {cx} {cy}"))?;
                            if i < steps {
                                thread::sleep(Duration::from_millis(step_ms));
                            }
                        }
                        let resp = session.send_ok("TOUCH 0")?;
                        Ok(json!({
                            "ok": true,
                            "mode": mode,
                            "from": [x, y],
                            "to": [end_x, end_y],
                            "steps": steps,
                            "response": resp,
                            "target": cfg.name
                        }))
                    }
                    other => Err(format!("unknown touch mode '{other}'")),
                }
            }
            "ps5_motion" => {
                let rest = args.get("rest").and_then(Value::as_bool).unwrap_or(false);
                let mut session = InputSession::connect(cfg, true)?;
                let cmd = if rest {
                    "MOTION 0 0 0 0 1000 0 0 0 0 1000".to_string()
                } else {
                    let gyro = read_vec3_milli(args.get("gyro"), [0, 0, 0])?;
                    let accel = read_vec3_milli(args.get("accel"), [0, 1000, 0])?;
                    if let Some(ori) = args.get("orientation") {
                        let q = read_vec4_milli(ori)?;
                        format!(
                            "MOTION {} {} {} {} {} {} {} {} {} {}",
                            gyro[0], gyro[1], gyro[2], accel[0], accel[1], accel[2], q[0], q[1], q[2], q[3]
                        )
                    } else {
                        format!(
                            "MOTION {} {} {} {} {} {}",
                            gyro[0], gyro[1], gyro[2], accel[0], accel[1], accel[2]
                        )
                    }
                };
                let resp = session.send_ok(&cmd)?;
                Ok(json!({ "ok": true, "command": cmd, "response": resp, "target": cfg.name }))
            }
            "ps5_play_macro" => {
                let steps = args
                    .get("steps")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "missing required array parameter 'steps'".to_string())?;
                if steps.is_empty() || steps.len() > 128 {
                    return Err("'steps' must contain between 1 and 128 entries".to_string());
                }
                let release_at_end = args
                    .get("release_at_end")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);

                let mut session = InputSession::connect(cfg, true)?;
                let mut executed = Vec::with_capacity(steps.len());

                for (idx, step) in steps.iter().enumerate() {
                    let action = step
                        .get("action")
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("step[{idx}] missing 'action'"))?;
                    match action {
                        "wait" => {
                            let ms = step
                                .get("ms")
                                .or_else(|| step.get("duration_ms"))
                                .and_then(Value::as_u64)
                                .ok_or_else(|| format!("step[{idx}] wait requires 'ms'"))?
                                .min(10_000);
                            thread::sleep(Duration::from_millis(ms));
                            executed.push(format!("wait:{ms}ms"));
                        }
                        "press" => {
                            let btn = req_button(step, "button")?;
                            let hold = clamp_hold(step.get("hold_ms").and_then(Value::as_u64), DEFAULT_HOLD_MS)?;
                            let r = session.send_ok(&format!("PRESS {btn} {hold}"))?;
                            executed.push(r);
                        }
                        "hold" => {
                            let btn = req_button(step, "button")?;
                            let r = session.send_ok(&format!("HOLD {btn}"))?;
                            executed.push(r);
                        }
                        "release" => {
                            let cmd = match step.get("button").and_then(Value::as_str) {
                                Some(b) if !b.trim().is_empty() => {
                                    validate_button(b.trim())?;
                                    format!("RELEASE {}", b.trim())
                                }
                                _ => "RELEASE".to_string(),
                            };
                            executed.push(session.send_ok(&cmd)?);
                        }
                        "stick" => {
                            let side = step
                                .get("stick")
                                .and_then(Value::as_str)
                                .ok_or_else(|| format!("step[{idx}] stick missing 'stick'"))?;
                            if side != "left" && side != "right" {
                                return Err(format!("step[{idx}] invalid stick '{side}'"));
                            }
                            let x = norm_axis(step.get("x").and_then(Value::as_f64), "x")?;
                            let y = norm_axis(step.get("y").and_then(Value::as_f64), "y")?;
                            let dur = parse_optional_duration(step.get("duration_ms").and_then(Value::as_u64))?;
                            let cmd = if dur > 0 {
                                format!("STICK {side} {x} {y} {dur}")
                            } else {
                                format!("STICK {side} {x} {y}")
                            };
                            executed.push(session.send_ok(&cmd)?);
                        }
                        "trigger" => {
                            let side = step
                                .get("trigger")
                                .and_then(Value::as_str)
                                .ok_or_else(|| format!("step[{idx}] trigger missing 'trigger'"))?;
                            if side != "l2" && side != "r2" {
                                return Err(format!("step[{idx}] invalid trigger '{side}'"));
                            }
                            let val_f = step
                                .get("value")
                                .and_then(Value::as_f64)
                                .ok_or_else(|| format!("step[{idx}] trigger missing 'value'"))?;
                            if !(0.0..=1.0).contains(&val_f) {
                                return Err(format!("step[{idx}] trigger value out of [0,1]"));
                            }
                            let val = (val_f * 255.0).round() as u8;
                            let dur = parse_optional_duration(step.get("duration_ms").and_then(Value::as_u64))?;
                            let cmd = if dur > 0 {
                                format!("TRIGGER {side} {val} {dur}")
                            } else {
                                format!("TRIGGER {side} {val}")
                            };
                            executed.push(session.send_ok(&cmd)?);
                        }
                        "touch" => {
                            let x = step.get("x").and_then(Value::as_u64).unwrap_or(960) as u16;
                            let y = step.get("y").and_then(Value::as_u64).unwrap_or(540) as u16;
                            if x > TOUCH_MAX_X || y > TOUCH_MAX_Y {
                                return Err(format!("step[{idx}] touch coordinates out of bounds"));
                            }
                            let hold = step.get("duration_ms").and_then(Value::as_u64).unwrap_or(80).clamp(10, 5000);
                            session.send_ok(&format!("TOUCH 1 1 {x} {y}"))?;
                            thread::sleep(Duration::from_millis(hold));
                            executed.push(session.send_ok("TOUCH 0")?);
                        }
                        "state" => {
                            let mask = match step.get("button").and_then(Value::as_str) {
                                Some(b) if !b.trim().is_empty() => {
                                    parse_button_combo(b.trim())
                                        .ok_or_else(|| format!("step[{idx}] invalid button '{b}'"))?
                                }
                                _ => 0,
                            };
                            let r = session.send_ok(&format!("STATE {mask:08x} 128 128 128 128 0 0"))?;
                            executed.push(r);
                        }
                        other => return Err(format!("step[{idx}] unknown action '{other}'")),
                    }
                }

                if release_at_end {
                    let _ = session.send_ok("RELEASE");
                }

                Ok(json!({
                    "ok": true,
                    "steps_executed": executed.len(),
                    "release_at_end": release_at_end,
                    "results": executed,
                    "target": cfg.name
                }))
            }
            _ => Err(format!("Unknown tool: {name}")),
        }
    }
}

fn validate_button(spec: &str) -> Result<(), String> {
    if parse_button_combo(spec).is_none() {
        return Err(format!(
            "invalid button or combo '{spec}'. Valid names: CROSS, CIRCLE, SQUARE, TRIANGLE, UP, DOWN, LEFT, RIGHT, L1, R1, L2, R2, L3, R3, OPTIONS, CREATE, PS, TOUCHPAD (combine with '+')"
        ));
    }
    Ok(())
}

fn req_button(args: &Value, key: &str) -> Result<String, String> {
    let raw = args
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required parameter '{key}'"))?;
    validate_button(raw)?;
    Ok(raw.to_uppercase())
}

fn clamp_hold(val: Option<u64>, default: u32) -> Result<u32, String> {
    let ms = val.unwrap_or(default as u64);
    if ms < MIN_HOLD_MS as u64 || ms > MAX_HOLD_MS as u64 {
        return Err(format!(
            "hold_ms must be between {MIN_HOLD_MS} and {MAX_HOLD_MS}"
        ));
    }
    Ok(ms as u32)
}

fn parse_optional_duration(val: Option<u64>) -> Result<u32, String> {
    match val {
        None | Some(0) => Ok(0),
        Some(ms) if ms >= MIN_HOLD_MS as u64 && ms <= MAX_HOLD_MS as u64 => Ok(ms as u32),
        Some(_) => Err(format!(
            "duration_ms must be 0 or between {MIN_HOLD_MS} and {MAX_HOLD_MS}"
        )),
    }
}

fn norm_axis(val: Option<f64>, name: &str) -> Result<i16, String> {
    let f = val.ok_or_else(|| format!("missing required parameter '{name}'"))?;
    if !(-1.0..=1.0).contains(&f) {
        return Err(format!("parameter '{name}' must be in [-1.0, 1.0]"));
    }
    Ok((f * 1000.0).round().clamp(-1000.0, 1000.0) as i16)
}

fn read_vec3_milli(val: Option<&Value>, default: [i32; 3]) -> Result<[i32; 3], String> {
    let Some(v) = val else {
        return Ok(default);
    };
    let arr = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| "expected a 3-element numeric array".to_string())?;
    let mut out = [0i32; 3];
    for (i, item) in arr.iter().enumerate() {
        let f = item
            .as_f64()
            .ok_or_else(|| "expected numeric vector component".to_string())?;
        out[i] = (f * 1000.0).round() as i32;
    }
    Ok(out)
}

fn read_vec4_milli(v: &Value) -> Result<[i32; 4], String> {
    let arr = v
        .as_array()
        .filter(|a| a.len() == 4)
        .ok_or_else(|| "expected a 4-element numeric array for orientation".to_string())?;
    let mut out = [0i32; 4];
    for (i, item) in arr.iter().enumerate() {
        let f = item
            .as_f64()
            .ok_or_else(|| "expected numeric quaternion component".to_string())?;
        out[i] = (f * 1000.0).round() as i32;
    }
    Ok(out)
}
