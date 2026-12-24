"""Mock dual-mode (HTTP + TCP) ps5-inputd server and full tool/protocol tests."""

from __future__ import annotations

import asyncio
import json
import urllib.parse
from pathlib import Path
from typing import Any

import httpx
import pytest
from mcp.server.mcpserver.exceptions import ToolError

from ps5_input_mcp import server
from ps5_input_mcp.config import TargetRegistry


class MockPS5InputDaemon:
    """Simulates ps5-inputd.elf serving BOTH HTTP (/ + /api/* with X-PIN) and TCP on one port."""

    def __init__(self, pin: str = "654321") -> None:
        self.pin = pin
        self.failed_tries = 0
        self.locked = False
        self.connected = False
        self.buttons_mask = 0
        self.lx = 128
        self.ly = 128
        self.rx = 128
        self.ry = 128
        self.l2 = 0
        self.r2 = 0
        self.touch_count = 0
        self.log: list[str] = []
        self._server: asyncio.AbstractServer | None = None
        self.port = 0

    async def start(self) -> None:
        self._server = await asyncio.start_server(self._handle, "127.0.0.1", 0)
        sock = self._server.sockets[0]
        self.port = sock.getsockname()[1]

    async def stop(self) -> None:
        if self._server is not None:
            self._server.close()
            await self._server.wait_closed()

    def _check_pin(self, candidate: str) -> tuple[bool, int, dict[str, Any]]:
        if self.locked:
            return False, 429, {"ok": False, "error": "locked", "remaining_ms": 30000}
        if candidate == self.pin:
            self.failed_tries = 0
            return True, 200, {}
        self.failed_tries += 1
        if self.failed_tries >= 5:
            self.locked = True
            return False, 429, {"ok": False, "error": "locked", "remaining_ms": 30000}
        return False, 401, {"ok": False, "error": "auth_failed", "remaining_tries": 5 - self.failed_tries}

    async def _send_http(self, writer: asyncio.StreamWriter, status: str, ctype: str, body: bytes) -> None:
        hdr = (
            f"HTTP/1.1 {status}\r\n"
            f"Content-Type: {ctype}\r\n"
            f"Content-Length: {len(body)}\r\n"
            f"Connection: close\r\n\r\n"
        ).encode("ascii")
        writer.write(hdr + body)
        await writer.drain()

    async def _handle(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            first = await reader.readline()
            if not first:
                return
            line = first.decode("utf-8", errors="replace").strip()
            parts = line.split()
            if len(parts) == 3 and parts[2].startswith("HTTP/1."):
                await self._handle_http(parts[0], parts[1], reader, writer)
            else:
                await self._handle_tcp(line, reader, writer)
        finally:
            writer.close()
            await writer.wait_closed()

    async def _handle_http(
        self, method: str, target: str, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        pin_hdr = ""
        while True:
            h = await reader.readline()
            if not h or h in (b"\r\n", b"\n"):
                break
            hs = h.decode("utf-8", errors="replace").strip()
            if hs.lower().startswith("x-pin:"):
                pin_hdr = hs.split(":", 1)[1].strip()

        parsed = urllib.parse.urlsplit(target)
        qs = urllib.parse.parse_qs(parsed.query, keep_blank_values=True)
        self.log.append(f"HTTP {method} {parsed.path}")

        if method == "GET" and parsed.path in ("/", "/index.html"):
            await self._send_http(writer, "200 OK", "text/html; charset=utf-8", b"<html>DualSense</html>")
            return
        if method == "GET" and parsed.path == "/api/status":
            body = json.dumps(
                {
                    "ok": True,
                    "version": "0.2.0",
                    "firmware": "FW13.60",
                    "connected": self.connected,
                    "user_id": "10000000",
                    "handle": "0034030d" if self.connected else "00000000",
                    "insert_mode": "long",
                }
            ).encode()
            await self._send_http(writer, "200 OK", "application/json", body)
            return

        ok_pin, code, err_body = self._check_pin(pin_hdr)
        if not ok_pin:
            status = "429 Too Many Requests" if code == 429 else "401 Unauthorized"
            await self._send_http(writer, status, "application/json", json.dumps(err_body).encode())
            return

        if method == "GET" and parsed.path == "/api/probe":
            resp = {"ok": True, "hid_open": True, "default_user": "10000000", "connected": self.connected}
        elif method == "POST" and parsed.path == "/api/connect":
            self.connected = True
            resp = {"ok": True, "connected": True, "user_id": qs.get("user_id", ["10000000"])[0]}
        elif method == "POST" and parsed.path == "/api/disconnect":
            self.connected = False
            self.buttons_mask = 0
            resp = {"ok": True, "connected": False}
        elif method == "POST" and parsed.path == "/api/press":
            self.connected = True
            resp = {"ok": True, "action": "press", "button": qs.get("button", [""])[0]}
        elif method == "POST" and parsed.path == "/api/hold":
            self.connected = True
            self.buttons_mask = 1
            resp = {"ok": True, "action": "hold"}
        elif method == "POST" and parsed.path == "/api/release":
            self.buttons_mask = 0
            self.lx = self.ly = self.rx = self.ry = 128
            self.l2 = self.r2 = 0
            self.touch_count = 0
            resp = {"ok": True, "action": "release"}
        elif method == "POST" and parsed.path == "/api/stick":
            self.connected = True
            resp = {"ok": True, "action": "stick", "stick": qs.get("stick", [""])[0]}
        elif method == "POST" and parsed.path == "/api/trigger":
            self.connected = True
            resp = {"ok": True, "action": "trigger", "value": int(qs.get("value", ["0"])[0])}
        elif method == "POST" and parsed.path == "/api/touch":
            self.connected = True
            self.touch_count = int(qs.get("count", ["0"])[0])
            resp = {"ok": True, "action": "touch", "count": self.touch_count}
        elif method == "POST" and parsed.path == "/api/motion":
            self.connected = True
            resp = {"ok": True, "action": "motion"}
        else:
            await self._send_http(writer, "404 Not Found", "application/json", b'{"ok":false}')
            return

        await self._send_http(writer, "200 OK", "application/json", json.dumps(resp).encode())

    async def _handle_tcp(
        self, first_line: str, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        authed = False
        pending: str | None = first_line
        while True:
            if pending is not None:
                line = pending
                pending = None
            else:
                raw = await reader.readline()
                if not raw:
                    break
                line = raw.decode("utf-8", errors="replace").strip()
            if not line:
                continue
            self.log.append(f"TCP {line}")
            parts = line.split()
            verb = parts[0].upper()
            if verb == "AUTH" and len(parts) == 2:
                ok_pin, code, err = self._check_pin(parts[1])
                if ok_pin:
                    authed = True
                    reply = "OK AUTH\n"
                elif code == 429:
                    reply = f"ERR LOCKED {err['remaining_ms']}\n"
                else:
                    reply = f"ERR AUTH_FAILED {err['remaining_tries']}\n"
            elif not authed:
                reply = "ERR UNAUTHORIZED\n"
            elif verb in ("PRESS", "HOLD", "RELEASE", "STICK", "TRIGGER", "TOUCH", "STATE"):
                self.connected = True
                if verb == "RELEASE":
                    self.buttons_mask = 0
                reply = f"OK {verb}\n"
            else:
                reply = "ERR UNKNOWN_CMD\n"
            writer.write(reply.encode("ascii"))
            await writer.drain()


@pytest.mark.asyncio
async def test_web_ui_and_full_mcp_tool_flow(monkeypatch: pytest.MonkeyPatch) -> None:
    daemon = MockPS5InputDaemon(pin="654321")
    await daemon.start()
    try:
        monkeypatch.setenv("PS5_HOST", "127.0.0.1")
        monkeypatch.setenv("PS5_INPUT_PORT", str(daemon.port))
        monkeypatch.setenv("PS5_INPUT_PIN", "654321")
        monkeypatch.delenv("PS5_TARGETS", raising=False)
        monkeypatch.delenv("PS5_TARGETS_FILE", raising=False)

        # Verify embedded Web DualSense UI endpoint works on the same port.
        async with httpx.AsyncClient() as http:
            ui = await http.get(f"http://127.0.0.1:{daemon.port}/")
            assert ui.status_code == 200
            assert "DualSense" in ui.text

        st = json.loads(await server.ps5_input_status(run_probe=True))
        assert st["ok"] is True
        assert st["probe"]["hid_open"] is True

        conn = json.loads(await server.ps5_input_connect())
        assert conn["connected"] is True

        pr = json.loads(await server.ps5_press("CROSS+L1", hold_ms=20))
        assert pr["ok"] is True

        await server.ps5_hold("R1")
        assert daemon.buttons_mask == 1
        await server.ps5_release()
        assert daemon.buttons_mask == 0

        st_res = json.loads(await server.ps5_stick("left", 1.0, -0.5, duration_ms=20))
        assert st_res["ok"] is True

        tr_res = json.loads(await server.ps5_trigger("r2", 1.0))
        assert tr_res["value"] == 255

        tp_res = json.loads(await server.ps5_touch(mode="swipe", x=100, y=100, end_x=500, end_y=500, duration_ms=30, steps=3))
        assert tp_res["ok"] is True

        mo_res = json.loads(await server.ps5_motion(gyro=[0.2, 0.0, 0.0], accel=[0.0, 1.0, 0.0]))
        assert mo_res["ok"] is True

        macro = json.loads(
            await server.ps5_play_macro(
                steps=[
                    {"action": "press", "button": "UP", "hold_ms": 15},
                    {"action": "wait", "ms": 10},
                    {"action": "press", "button": "CROSS", "hold_ms": 15},
                    {"action": "stick", "stick": "right", "x": -0.5, "y": 0.5, "duration_ms": 15},
                ]
            )
        )
        assert macro["steps_executed"] == 4
        assert any(line.startswith("TCP PRESS CROSS") for line in daemon.log)

        disc = json.loads(await server.ps5_input_disconnect())
        assert disc["connected"] is False
    finally:
        await daemon.stop()


@pytest.mark.asyncio
async def test_pin_lockout_and_multi_console_deploy(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    d_alpha = MockPS5InputDaemon(pin="111111")
    d_beta = MockPS5InputDaemon(pin="222222")
    await d_alpha.start()
    await d_beta.start()

    received = bytearray()

    async def elfldr_handler(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        received.extend(await reader.read())
        writer.close()
        await writer.wait_closed()

    elfldr = await asyncio.start_server(elfldr_handler, "127.0.0.1", 0)
    elfldr_port = elfldr.sockets[0].getsockname()[1]

    fake_elf = tmp_path / "ps5-inputd.elf"
    fake_elf.write_bytes(b"\x7fELFmock-ps5-inputd")

    try:
        targets = {
            "alpha": {
                "host": "127.0.0.1",
                "port": d_alpha.port,
                "elfldr_port": elfldr_port,
                "pin": "000000",  # wrong PIN to test 5-try lockout
                "payload_path": str(fake_elf),
            },
            "beta": {
                "host": "127.0.0.1",
                "port": d_beta.port,
                "pin": "222222",
            },
        }
        monkeypatch.setenv("PS5_TARGETS", json.dumps(targets))
        monkeypatch.delenv("PS5_HOST", raising=False)

        # Deploy works on alpha (elfldr + unauthenticated /api/status poll)
        dep = json.loads(await server.ps5_input_deploy_payload(target="alpha"))
        assert dep["ok"] is True
        assert bytes(received) == b"\x7fELFmock-ps5-inputd"

        # 5 wrong PIN tries trigger HTTP 429 lockout on alpha
        for _ in range(4):
            with pytest.raises(ToolError, match="HTTP 401"):
                await server.ps5_input_connect(target="alpha")
        with pytest.raises(ToolError, match="HTTP 429"):
            await server.ps5_input_connect(target="alpha")

        # Beta works independently
        res_beta = json.loads(await server.ps5_press("CROSS", hold_ms=15, target="beta"))
        assert res_beta["target"] == "beta"
        assert d_beta.connected is True
    finally:
        elfldr.close()
        await elfldr.wait_closed()
        await d_alpha.stop()
        await d_beta.stop()


def test_target_registry_classic_vs_multi() -> None:
    reg = TargetRegistry.from_env({"PS5_HOST": "192.0.2.1", "PS5_INPUT_PIN": "123456"})
    assert not reg.is_multi_console
    assert reg.resolve().host == "192.0.2.1"
    with pytest.raises(ValueError, match="multi-console mode is not enabled"):
        reg.resolve("dev")
