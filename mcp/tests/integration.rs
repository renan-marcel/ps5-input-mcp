//! End-to-end integration tests with a mock `ps5-inputd` TCP server and mock `elfldr`.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ps5_input_mcp::config::TargetRegistry;
use ps5_input_mcp::mcp::McpServer;
use ps5_input_protocol::auth::{AuthGuard, AuthOutcome};
use ps5_input_protocol::command::{parse_command, Command, StickSide, TriggerSide};
use ps5_input_protocol::pad::{stick_milli_to_u8, PadState, STICK_CENTER};
use ps5_input_protocol::VERSION;
use serde_json::{json, Value};

struct MockPs5 {
    port: u16,
    stop: Arc<AtomicBool>,
    commands_log: Arc<Mutex<Vec<String>>>,
    pad_state: Arc<Mutex<PadState>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockPs5 {
    fn start(pin: [u8; 6]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let commands_log = Arc::new(Mutex::new(Vec::new()));
        let pad_state = Arc::new(Mutex::new(PadState::neutral()));

        let stop_bg = stop.clone();
        let log_bg = commands_log.clone();
        let pad_bg = pad_state.clone();

        let handle = thread::spawn(move || {
            let mut auth = AuthGuard::new(pin);
            let mut connected = false;
            let mut now_ms = 1_000u64;

            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut writer = stream.try_clone().unwrap();
                        let mut reader = BufReader::new(stream);
                        let mut authed = false;
                        let mut line = String::new();

                        while reader.read_line(&mut line).unwrap_or(0) > 0 {
                            let trimmed = line.trim().to_string();
                            line.clear();
                            if trimmed.is_empty() {
                                continue;
                            }
                            log_bg.lock().unwrap().push(trimmed.clone());

                            let resp = match parse_command(&trimmed) {
                                Ok(Command::Ping) => format!(
                                    "OK {} FW13.60 connected={} user_id=10000000 handle={:08x}\n",
                                    VERSION,
                                    u8::from(connected),
                                    if connected { 0x0034_030d } else { 0 }
                                ),
                                Ok(Command::Auth(p)) => {
                                    now_ms += 10;
                                    match auth.verify(p.as_bytes(), now_ms) {
                                        AuthOutcome::Accepted => {
                                            authed = true;
                                            "OK AUTH\n".to_string()
                                        }
                                        AuthOutcome::Rejected { remaining_tries } => {
                                            authed = false;
                                            format!("ERR AUTH_FAILED {remaining_tries}\n")
                                        }
                                        AuthOutcome::Locked { remaining_ms } => {
                                            authed = false;
                                            format!("ERR LOCKED {remaining_ms}\n")
                                        }
                                    }
                                }
                                _ if !authed => "ERR UNAUTHORIZED\n".to_string(),
                                Ok(Command::Probe) => format!(
                                    "OK hid_open=1 default_user=10000000 connected={} insert_mode=long handle={:08x}\n",
                                    u8::from(connected),
                                    if connected { 0x0034_030d } else { 0 }
                                ),
                                Ok(Command::Connect { user_id }) => {
                                    connected = true;
                                    let uid = user_id.unwrap_or(0x1000_0000);
                                    format!("OK CONNECTED user_id={uid:08x} handle=0034030d mode=long\n")
                                }
                                Ok(Command::Disconnect) => {
                                    connected = false;
                                    *pad_bg.lock().unwrap() = PadState::neutral();
                                    "OK DISCONNECTED\n".to_string()
                                }
                                Ok(Command::Press { mask, hold_ms }) => {
                                    connected = true;
                                    format!("OK PRESSED mask={mask:08x} hold_ms={hold_ms}\n")
                                }
                                Ok(Command::Hold { mask }) => {
                                    connected = true;
                                    let mut st = pad_bg.lock().unwrap();
                                    st.buttons |= mask;
                                    format!("OK HELD mask={:08x}\n", st.buttons)
                                }
                                Ok(Command::Release { mask }) => {
                                    let mut st = pad_bg.lock().unwrap();
                                    match mask {
                                        None => *st = PadState::neutral(),
                                        Some(m) => st.buttons &= !m,
                                    }
                                    format!("OK RELEASED mask={:08x}\n", st.buttons)
                                }
                                Ok(Command::Stick {
                                    side,
                                    x_milli,
                                    y_milli,
                                    duration_ms,
                                }) => {
                                    connected = true;
                                    let rx = stick_milli_to_u8(x_milli);
                                    let ry = stick_milli_to_u8(y_milli);
                                    let mut st = pad_bg.lock().unwrap();
                                    if duration_ms == 0 {
                                        match side {
                                            StickSide::Left => {
                                                st.lx = rx;
                                                st.ly = ry;
                                            }
                                            StickSide::Right => {
                                                st.rx = rx;
                                                st.ry = ry;
                                            }
                                        }
                                    } else {
                                        match side {
                                            StickSide::Left => {
                                                st.lx = STICK_CENTER;
                                                st.ly = STICK_CENTER;
                                            }
                                            StickSide::Right => {
                                                st.rx = STICK_CENTER;
                                                st.ry = STICK_CENTER;
                                            }
                                        }
                                    }
                                    let sname = if side == StickSide::Left { "left" } else { "right" };
                                    format!("OK STICK {sname} {rx} {ry}\n")
                                }
                                Ok(Command::Trigger {
                                    side,
                                    value,
                                    duration_ms,
                                }) => {
                                    connected = true;
                                    let mut st = pad_bg.lock().unwrap();
                                    let final_val = if duration_ms > 0 { 0 } else { value };
                                    match side {
                                        TriggerSide::L2 => st.l2 = final_val,
                                        TriggerSide::R2 => st.r2 = final_val,
                                    }
                                    let sname = if side == TriggerSide::L2 { "l2" } else { "r2" };
                                    format!("OK TRIGGER {sname} {value}\n")
                                }
                                Ok(Command::Touch { count, points }) => {
                                    connected = true;
                                    let mut st = pad_bg.lock().unwrap();
                                    st.touch_count = count;
                                    st.touches = points;
                                    format!("OK TOUCH {count}\n")
                                }
                                Ok(Command::Motion {
                                    gyro,
                                    accel,
                                    orientation,
                                }) => {
                                    connected = true;
                                    let mut st = pad_bg.lock().unwrap();
                                    st.motion.gyro = gyro;
                                    st.motion.accel = accel;
                                    if let Some(q) = orientation {
                                        st.motion.orientation = q;
                                    }
                                    "OK MOTION\n".to_string()
                                }
                                Ok(Command::State {
                                    buttons,
                                    lx,
                                    ly,
                                    rx,
                                    ry,
                                    l2,
                                    r2,
                                }) => {
                                    connected = true;
                                    let mut st = pad_bg.lock().unwrap();
                                    st.buttons = buttons;
                                    st.lx = lx;
                                    st.ly = ly;
                                    st.rx = rx;
                                    st.ry = ry;
                                    st.l2 = l2;
                                    st.r2 = r2;
                                    "OK STATE\n".to_string()
                                }
                                Ok(Command::Shutdown) => {
                                    let _ = writer.write_all(b"OK BYE\n");
                                    break;
                                }
                                Err(_) => "ERR INVALID_ARGS\n".to_string(),
                            };

                            if writer.write_all(resp.as_bytes()).is_err() {
                                break;
                            }
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            stop,
            commands_log,
            pad_state,
            handle: Some(handle),
        }
    }
}

impl Drop for MockPs5 {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn call_tool(server: &McpServer, name: &str, args: Value) -> (bool, Value) {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": args
        }
    });
    let resp = server.handle_message(&req).unwrap();
    let is_error = resp
        .pointer("/result/isError")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let text = resp
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("");
    let parsed = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()));
    (is_error, parsed)
}

#[test]
fn mcp_initialize_and_tool_listing() {
    let reg = TargetRegistry::from_map(&BTreeMap::new()).unwrap();
    let server = McpServer::new(reg);

    let init = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        }))
        .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "ps5-input-mcp");
    assert_eq!(init["result"]["serverInfo"]["version"], VERSION);

    let list = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }))
        .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 12);
}

#[test]
fn full_virtual_dualsense_tool_flow_and_macro() {
    let mock = MockPs5::start(*b"654321");
    let mut env = BTreeMap::new();
    env.insert("PS5_HOST".into(), "127.0.0.1".into());
    env.insert("PS5_INPUT_PORT".into(), mock.port.to_string());
    env.insert("PS5_INPUT_PIN".into(), "654321".into());

    let server = McpServer::new(TargetRegistry::from_map(&env).unwrap());

    let (err, res) = call_tool(&server, "ps5_input_status", json!({ "run_probe": true }));
    assert!(!err, "status failed: {res}");
    assert!(res["probe"].as_str().unwrap().contains("hid_open=1"));

    let (err, res) = call_tool(&server, "ps5_input_connect", json!({}));
    assert!(!err, "connect failed: {res}");
    assert!(res["response"].as_str().unwrap().contains("user_id=10000000"));

    let (err, _) = call_tool(&server, "ps5_press", json!({ "button": "CROSS+L1", "hold_ms": 20 }));
    assert!(!err);

    let (err, _) = call_tool(&server, "ps5_hold", json!({ "button": "R1" }));
    assert!(!err);
    assert_eq!(mock.pad_state.lock().unwrap().buttons, ps5_input_protocol::pad::buttons::R1);

    let (err, _) = call_tool(&server, "ps5_stick", json!({ "stick": "left", "x": 1.0, "y": -1.0 }));
    assert!(!err);
    {
        let st = mock.pad_state.lock().unwrap();
        assert_eq!(st.lx, 255);
        assert_eq!(st.ly, 0);
    }

    let (err, _) = call_tool(&server, "ps5_trigger", json!({ "trigger": "r2", "value": 1.0 }));
    assert!(!err);
    assert_eq!(mock.pad_state.lock().unwrap().r2, 255);

    let (err, _) = call_tool(&server, "ps5_touch", json!({ "mode": "set", "x": 500, "y": 400 }));
    assert!(!err);
    assert_eq!(mock.pad_state.lock().unwrap().touch_count, 1);

    let (err, _) = call_tool(
        &server,
        "ps5_motion",
        json!({ "gyro": [0.5, -0.25, 0.0], "accel": [0.0, 1.0, 0.0] }),
    );
    assert!(!err);

    let (err, res) = call_tool(
        &server,
        "ps5_play_macro",
        json!({
            "steps": [
                { "action": "press", "button": "UP", "hold_ms": 15 },
                { "action": "wait", "ms": 10 },
                { "action": "press", "button": "CROSS", "hold_ms": 15 },
                { "action": "stick", "stick": "right", "x": -0.5, "y": 0.5, "duration_ms": 15 }
            ],
            "release_at_end": true
        }),
    );
    assert!(!err, "macro failed: {res}");
    assert_eq!(res["steps_executed"], 4);
    assert!(mock.pad_state.lock().unwrap().is_neutral());

    let (err, _) = call_tool(&server, "ps5_input_disconnect", json!({}));
    assert!(!err);
}

#[test]
fn wrong_pin_triggers_lockout_after_five_tries() {
    let mock = MockPs5::start(*b"999999");
    let mut env = BTreeMap::new();
    env.insert("PS5_HOST".into(), "127.0.0.1".into());
    env.insert("PS5_INPUT_PORT".into(), mock.port.to_string());
    env.insert("PS5_INPUT_PIN".into(), "000000".into());

    let server = McpServer::new(TargetRegistry::from_map(&env).unwrap());
    for expected_rem in [4, 3, 2, 1] {
        let (err, msg) = call_tool(&server, "ps5_input_connect", json!({}));
        assert!(err);
        assert!(
            msg.as_str().unwrap().contains(&format!("ERR AUTH_FAILED {expected_rem}")),
            "unexpected message: {msg}"
        );
    }
    let (err, msg) = call_tool(&server, "ps5_input_connect", json!({}));
    assert!(err);
    assert!(msg.as_str().unwrap().contains("ERR LOCKED 30000"), "got: {msg}");
}

#[test]
fn multi_console_routing_and_elfldr_deploy() {
    let mock_a = MockPs5::start(*b"111111");
    let mock_b = MockPs5::start(*b"222222");

    // Mock elfldr listener for mock_a
    let elfldr = TcpListener::bind("127.0.0.1:0").unwrap();
    let elfldr_port = elfldr.local_addr().unwrap().port();
    let received_elf = Arc::new(Mutex::new(Vec::new()));
    let recv_bg = received_elf.clone();
    let elf_thread = thread::spawn(move || {
        if let Ok((mut s, _)) = elfldr.accept() {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            *recv_bg.lock().unwrap() = buf;
        }
    });

    let tmp_elf = std::env::temp_dir().join("ps5-input-test-dummy.elf");
    std::fs::write(&tmp_elf, b"\x7fELFdummy-payload-bytes").unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "PS5_TARGETS".into(),
        json!({
            "alpha": { "host": "127.0.0.1", "port": mock_a.port, "elfldr_port": elfldr_port, "pin": "111111", "payload_path": tmp_elf.to_string_lossy() },
            "beta":  { "host": "127.0.0.1", "port": mock_b.port, "pin": "222222" }
        })
        .to_string(),
    );

    let server = McpServer::new(TargetRegistry::from_map(&env).unwrap());

    let (err, res) = call_tool(&server, "ps5_input_deploy_payload", json!({ "target": "alpha" }));
    assert!(!err, "deploy failed: {res}");
    elf_thread.join().unwrap();
    assert_eq!(*received_elf.lock().unwrap(), b"\x7fELFdummy-payload-bytes");

    let (err, _) = call_tool(&server, "ps5_press", json!({ "button": "CROSS", "hold_ms": 15, "target": "beta" }));
    assert!(!err);
    assert!(mock_b.commands_log.lock().unwrap().iter().any(|c| c.starts_with("PRESS CROSS")));
    assert!(!mock_a.commands_log.lock().unwrap().iter().any(|c| c.starts_with("PRESS CROSS")));

    let _ = std::fs::remove_file(&tmp_elf);
}
