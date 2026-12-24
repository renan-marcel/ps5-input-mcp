//! `ps5-inputd` — Resident `#![no_std]` Rust PS5 virtual DualSense daemon.
//!
//! Built on `renan-marcel/PS5_PayloadSDK` (`ps5-platform` + `ps5-sys`).
#![cfg_attr(not(test), no_std)]

mod buf;
mod hid;
mod shim;

use core::ffi::{c_char, c_int, CStr};
use core::fmt::Write;
use core::time::Duration;

use ps5_input_protocol::auth::{is_valid_pin_bytes, AuthGuard, AuthOutcome};
use ps5_input_protocol::command::{parse_command, Command, ParseError, StickSide, TriggerSide};
use ps5_input_protocol::pad::{buttons, stick_milli_to_u8, STICK_CENTER};
use ps5_input_protocol::{DEADMAN_TIMEOUT_MS, DEFAULT_PORT, PIN_LEN, VERSION};

use crate::buf::StackBuf;
use crate::hid::VirtualPad;

const DATA_DIR: &CStr = c"/data/ps5-input-mcp";
const PIN_PATH: &CStr = c"/data/ps5-input-mcp/pin.txt";
const QUIET_PATH: &CStr = c"/data/ps5-input-mcp/quiet";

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

fn send_line(cfd: c_int, msg: &str) -> bool {
    unsafe { shim::ps5_shim_send_all(cfd, msg.as_bytes().as_ptr(), msg.len()) == 0 }
}

fn read_line(cfd: c_int, out: &mut [u8], pad: &mut VirtualPad) -> Option<usize> {
    let mut len = 0usize;
    loop {
        if unsafe { shim::ps5_shim_stop_requested() != 0 } {
            return None;
        }
        enforce_deadman(pad);

        let mut byte = 0u8;
        let rc = unsafe { shim::ps5_shim_recv_byte(cfd, &mut byte, 500) };
        if rc == 0 {
            // Poll timeout: keep connection open while checking signals & deadman.
            continue;
        }
        if rc < 0 {
            return None;
        }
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

fn sleep_interruptible(ms: u32) {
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

/// Returns `true` if `SHUTDOWN` was requested.
fn handle_client(
    cfd: c_int,
    fw_str: &str,
    auth: &mut AuthGuard,
    pad: &mut VirtualPad,
) -> bool {
    let mut authed = false;
    let mut line_buf = [0u8; 512];
    let mut resp = StackBuf::<384>::new();

    while let Some(n) = read_line(cfd, &mut line_buf, pad) {
        resp.clear();
        let line = match core::str::from_utf8(&line_buf[..n]) {
            Ok(s) => s,
            Err(_) => {
                if !send_line(cfd, "ERR INVALID_UTF8\n") {
                    break;
                }
                continue;
            }
        };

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
                    resp,
                    "OK {} {} connected={} user_id={:08x} handle={:08x}",
                    VERSION,
                    fw_str,
                    u8::from(pad.is_connected()),
                    pad.user_id(),
                    pad.handle(),
                );
                if !send_line(cfd, resp.as_str()) {
                    break;
                }
                continue;
            }
            Command::Auth(pin_str) => {
                match auth.verify(pin_str.as_bytes(), now_ms()) {
                    AuthOutcome::Accepted => {
                        authed = true;
                        let _ = writeln!(resp, "OK AUTH");
                    }
                    AuthOutcome::Rejected { remaining_tries } => {
                        authed = false;
                        let _ = writeln!(resp, "ERR AUTH_FAILED {}", remaining_tries);
                    }
                    AuthOutcome::Locked { remaining_ms } => {
                        authed = false;
                        let _ = writeln!(resp, "ERR LOCKED {}", remaining_ms);
                    }
                }
                if !send_line(cfd, resp.as_str()) {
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

        match cmd {
            Command::Probe => {
                let (hid_ok, def_uid) = pad.probe();
                let _ = writeln!(
                    resp,
                    "OK hid_open={} default_user={:08x} connected={} insert_mode={} handle={:08x}",
                    u8::from(hid_ok),
                    def_uid,
                    u8::from(pad.is_connected()),
                    pad.insert_mode().as_str(),
                    pad.handle(),
                );
            }
            Command::Connect { user_id } => match pad.connect(user_id) {
                Ok(()) => {
                    let _ = writeln!(
                        resp,
                        "OK CONNECTED user_id={:08x} handle={:08x} mode={}",
                        pad.user_id(),
                        pad.handle(),
                        pad.insert_mode().as_str(),
                    );
                }
                Err(rc) => {
                    let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                }
            },
            Command::Disconnect => {
                pad.disconnect();
                let _ = writeln!(resp, "OK DISCONNECTED");
            }
            Command::Press { mask, hold_ms } => {
                if !pad.is_connected() {
                    if let Err(rc) = pad.connect(None) {
                        let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                        if !send_line(cfd, resp.as_str()) {
                            break;
                        }
                        continue;
                    }
                }
                let prev = pad.state().buttons;
                pad.state_mut().buttons = prev | mask;
                if let Err(rc) = pad.flush_state(now_ms()) {
                    let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
                } else {
                    sleep_interruptible(hold_ms);
                    pad.state_mut().buttons = prev;
                    let _ = pad.flush_state(now_ms());
                    let _ = writeln!(resp, "OK PRESSED mask={:08x} hold_ms={}", mask, hold_ms);
                }
            }
            Command::Hold { mask } => {
                if !pad.is_connected() {
                    if let Err(rc) = pad.connect(None) {
                        let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                        if !send_line(cfd, resp.as_str()) {
                            break;
                        }
                        continue;
                    }
                }
                pad.state_mut().buttons |= mask;
                match pad.flush_state(now_ms()) {
                    Ok(()) => {
                        let _ = writeln!(resp, "OK HELD mask={:08x}", pad.state().buttons);
                    }
                    Err(rc) => {
                        let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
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
                        let _ = writeln!(resp, "OK RELEASED mask={:08x}", pad.state().buttons);
                    }
                    Err(rc) => {
                        let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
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
                        let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                        if !send_line(cfd, resp.as_str()) {
                            break;
                        }
                        continue;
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
                    let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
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
                    let _ = writeln!(resp, "OK STICK {} {} {}", side_name, rx, ry);
                }
            }
            Command::Trigger {
                side,
                value,
                duration_ms,
            } => {
                if !pad.is_connected() {
                    if let Err(rc) = pad.connect(None) {
                        let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                        if !send_line(cfd, resp.as_str()) {
                            break;
                        }
                        continue;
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
                    let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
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
                    let _ = writeln!(resp, "OK TRIGGER {} {}", side_name, value);
                }
            }
            Command::Touch { count, points } => {
                if !pad.is_connected() {
                    if let Err(rc) = pad.connect(None) {
                        let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                        if !send_line(cfd, resp.as_str()) {
                            break;
                        }
                        continue;
                    }
                }
                pad.state_mut().touch_count = count;
                pad.state_mut().touches = points;
                match pad.flush_state(now_ms()) {
                    Ok(()) => {
                        let _ = writeln!(resp, "OK TOUCH {}", count);
                    }
                    Err(rc) => {
                        let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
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
                        let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                        if !send_line(cfd, resp.as_str()) {
                            break;
                        }
                        continue;
                    }
                }
                pad.state_mut().motion.gyro = gyro;
                pad.state_mut().motion.accel = accel;
                if let Some(q) = orientation {
                    pad.state_mut().motion.orientation = q;
                }
                match pad.flush_state(now_ms()) {
                    Ok(()) => {
                        let _ = writeln!(resp, "OK MOTION");
                    }
                    Err(rc) => {
                        let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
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
                        let _ = writeln!(resp, "ERR HID_CONNECT {}", rc);
                        if !send_line(cfd, resp.as_str()) {
                            break;
                        }
                        continue;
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
                        let _ = writeln!(resp, "OK STATE");
                    }
                    Err(rc) => {
                        let _ = writeln!(resp, "ERR HID_INSERT {}", rc);
                    }
                }
            }
            Command::Shutdown => {
                pad.disconnect();
                let _ = send_line(cfd, "OK BYE\n");
                return true;
            }
            Command::Ping | Command::Auth(_) => {}
        }

        if !send_line(cfd, resp.as_str()) {
            break;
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
            "ps5-inputd v{}\nPorta: {} | PIN: {}",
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
