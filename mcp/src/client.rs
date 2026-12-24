//! Synchronous TCP client for `ps5-inputd` (`:9096`) and `elfldr` (`:9021`).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::config::TargetConfig;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub struct InputSession {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
}

impl InputSession {
    pub fn connect(cfg: &TargetConfig, authenticate: bool) -> Result<Self, String> {
        let addr_str = format!("{}:{}", cfg.host, cfg.port);
        let addr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("failed to resolve '{addr_str}': {e}"))?
            .next()
            .ok_or_else(|| format!("no address resolved for '{addr_str}'"))?;

        let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
            .map_err(|e| format!("failed to connect to ps5-inputd at {addr_str}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(DEFAULT_TIMEOUT));
        let _ = stream.set_write_timeout(Some(DEFAULT_TIMEOUT));

        let read_clone = stream
            .try_clone()
            .map_err(|e| format!("failed to clone TCP stream: {e}"))?;

        let mut session = Self {
            writer: stream,
            reader: BufReader::new(read_clone),
        };

        if authenticate {
            let pin = cfg.pin.as_deref().ok_or_else(|| {
                "PS5_INPUT_PIN is not configured. Read the 6-digit PIN from the PS5 startup notification or /data/ps5-input-mcp/pin.txt.".to_string()
            })?;
            let resp = session.send_cmd(&format!("AUTH {pin}"))?;
            if !resp.starts_with("OK ") && resp != "OK" {
                return Err(format!("authentication failed: {resp}"));
            }
        }

        Ok(session)
    }

    pub fn send_cmd(&mut self, cmd: &str) -> Result<String, String> {
        let line = format!("{cmd}\n");
        self.writer
            .write_all(line.as_bytes())
            .map_err(|e| format!("TCP write failed for '{cmd}': {e}"))?;
        self.writer
            .flush()
            .map_err(|e| format!("TCP flush failed: {e}"))?;

        let mut resp = String::new();
        let n = self
            .reader
            .read_line(&mut resp)
            .map_err(|e| format!("TCP read failed after '{cmd}': {e}"))?;
        if n == 0 {
            return Err(format!("ps5-inputd closed connection after '{cmd}'"));
        }
        Ok(resp.trim_end_matches(&['\r', '\n'][..]).to_string())
    }

    pub fn send_ok(&mut self, cmd: &str) -> Result<String, String> {
        let resp = self.send_cmd(cmd)?;
        if resp == "OK" || resp.starts_with("OK ") {
            Ok(resp)
        } else {
            Err(format!("ps5-inputd error for '{cmd}': {resp}"))
        }
    }
}

/// Upload `ps5-inputd.elf` over raw TCP to `elfldr` (`PS5_ELFLDR_PORT`) and poll `PING`
/// until the daemon is ready.
pub fn deploy_payload(cfg: &TargetConfig, override_path: Option<&Path>) -> Result<String, String> {
    let path = override_path
        .or(cfg.payload_path.as_deref())
        .ok_or_else(|| {
            "payload path not provided; pass 'payload_path' or set PS5_PAYLOAD_PATH".to_string()
        })?;

    let elf_bytes = fs::read(path)
        .map_err(|e| format!("failed to read payload '{}': {e}", path.display()))?;
    if elf_bytes.len() < 4 || &elf_bytes[..4] != b"\x7fELF" {
        return Err(format!(
            "file '{}' is not a valid ELF binary",
            path.display()
        ));
    }

    let elfldr_addr_str = format!("{}:{}", cfg.host, cfg.elfldr_port);
    let addr = elfldr_addr_str
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve elfldr '{elfldr_addr_str}': {e}"))?
        .next()
        .ok_or_else(|| format!("no address resolved for '{elfldr_addr_str}'"))?;

    {
        let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
            .map_err(|e| format!("failed to connect to elfldr at {elfldr_addr_str}: {e}"))?;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        stream
            .write_all(&elf_bytes)
            .map_err(|e| format!("failed to send ELF bytes to elfldr: {e}"))?;
        stream
            .flush()
            .map_err(|e| format!("failed to flush ELF stream: {e}"))?;
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last_err = String::new();
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        match InputSession::connect(cfg, false).and_then(|mut s| s.send_ok("PING")) {
            Ok(pong) => return Ok(pong),
            Err(e) => last_err = e,
        }
    }

    Err(format!(
        "payload sent ({} bytes) to {elfldr_addr_str}, but PING did not respond within 10s: {last_err}",
        elf_bytes.len()
    ))
}
