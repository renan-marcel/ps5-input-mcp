"""Async HTTP + raw TCP client for ps5-inputd (:9096) and elfldr (:9021)."""

from __future__ import annotations

import asyncio
import time
from pathlib import Path
from typing import Any

import httpx

from .config import TargetConfig

VALID_BUTTONS = frozenset(
    {
        "CREATE",
        "SHARE",
        "L3",
        "R3",
        "OPTIONS",
        "START",
        "UP",
        "DPAD_UP",
        "RIGHT",
        "DPAD_RIGHT",
        "DOWN",
        "DPAD_DOWN",
        "LEFT",
        "DPAD_LEFT",
        "L2",
        "R2",
        "L1",
        "R1",
        "TRIANGLE",
        "CIRCLE",
        "CROSS",
        "X",
        "SQUARE",
        "PS",
        "HOME",
        "TOUCHPAD",
        "TOUCH",
    }
)

TOUCH_MAX_X = 1919
TOUCH_MAX_Y = 1079
MIN_HOLD_MS = 10
MAX_HOLD_MS = 10_000


class PS5InputError(RuntimeError):
    """Error returned by ps5-inputd or network transport."""


def validate_button_combo(spec: str) -> str:
    cleaned = spec.strip()
    if not cleaned:
        raise ValueError("button cannot be empty")
    parts = [p.strip().upper() for p in cleaned.split("+")]
    if any(not p or p not in VALID_BUTTONS for p in parts):
        raise ValueError(
            f"Invalid button or combo {spec!r}. Valid names: "
            "CROSS, CIRCLE, SQUARE, TRIANGLE, UP, DOWN, LEFT, RIGHT, "
            "L1, R1, L2, R2, L3, R3, OPTIONS, CREATE, PS, TOUCHPAD (combine with '+')."
        )
    return "+".join(parts)


class PS5InputClient:
    """Speaks HTTP REST (`/api/*` + `X-PIN`) and persistent TCP (`AUTH` + commands) to ps5-inputd."""

    def __init__(self, config: TargetConfig, timeout_sec: float = 15.0) -> None:
        self.config = config
        self.timeout_sec = timeout_sec

    def _require_pin(self) -> str:
        if not self.config.pin:
            raise PS5InputError(
                "PS5_INPUT_PIN is not configured. Read the 6-digit PIN from the PS5 startup "
                "notification or /data/ps5-input-mcp/pin.txt."
            )
        return self.config.pin

    async def http_request(
        self,
        method: str,
        path: str,
        *,
        params: dict[str, Any] | None = None,
        require_auth: bool = True,
    ) -> dict[str, Any]:
        headers: dict[str, str] = {}
        if require_auth:
            headers["X-PIN"] = self._require_pin()

        clean_params = {k: str(v) for k, v in (params or {}).items() if v is not None}
        url = f"{self.config.base_url}{path}"
        try:
            async with httpx.AsyncClient(timeout=self.timeout_sec) as client:
                resp = await client.request(method, url, params=clean_params, headers=headers)
        except httpx.HTTPError as exc:
            raise PS5InputError(f"Failed to reach ps5-inputd at {url}: {exc}") from exc

        try:
            data = resp.json()
        except ValueError:
            data = {"ok": False, "raw": resp.text}

        if resp.status_code == 401:
            rem = data.get("remaining_tries", "?")
            raise PS5InputError(
                f"PIN rejected by ps5-inputd (HTTP 401, remaining_tries={rem}). "
                "Stop and verify PS5_INPUT_PIN; 5 failed tries trigger a 30s lockout."
            )
        if resp.status_code == 429:
            rem_ms = data.get("remaining_ms", 30000)
            raise PS5InputError(
                f"ps5-inputd PIN locked for {rem_ms} ms after 5 failed attempts (HTTP 429)."
            )
        if resp.status_code >= 400 or not data.get("ok", False):
            raise PS5InputError(f"ps5-inputd HTTP {resp.status_code}: {data}")
        return data

    async def status(self) -> dict[str, Any]:
        return await self.http_request("GET", "/api/status", require_auth=False)

    async def probe(self) -> dict[str, Any]:
        return await self.http_request("GET", "/api/probe", require_auth=True)

    async def open_tcp_session(self) -> _TcpSession:
        pin = self._require_pin()
        try:
            reader, writer = await asyncio.wait_for(
                asyncio.open_connection(self.config.host, self.config.port),
                timeout=5.0,
            )
        except OSError as exc:
            raise PS5InputError(
                f"Failed to open TCP session to {self.config.host}:{self.config.port}: {exc}"
            ) from exc

        session = _TcpSession(reader, writer, self.timeout_sec)
        try:
            await session.send_ok(f"AUTH {pin}")
        except Exception:
            await session.close()
            raise
        return session

    async def deploy_payload(self, override_path: str | None = None) -> dict[str, Any]:
        path_str = override_path or self.config.payload_path
        if not path_str:
            raise PS5InputError("payload_path not provided and PS5_PAYLOAD_PATH is not set.")
        elf_path = Path(path_str)
        if not elf_path.is_file():
            raise PS5InputError(f"Payload file not found: {elf_path}")
        elf_bytes = elf_path.read_bytes()
        if len(elf_bytes) < 4 or elf_bytes[:4] != b"\x7fELF":
            raise PS5InputError(f"File is not a valid ELF binary: {elf_path}")

        try:
            _, writer = await asyncio.wait_for(
                asyncio.open_connection(self.config.host, self.config.elfldr_port),
                timeout=5.0,
            )
            writer.write(elf_bytes)
            await writer.drain()
            writer.close()
            await writer.wait_closed()
        except OSError as exc:
            raise PS5InputError(
                f"Failed to upload payload to elfldr {self.config.host}:{self.config.elfldr_port}: {exc}"
            ) from exc

        deadline = time.monotonic() + 10.0
        last_err = ""
        while time.monotonic() < deadline:
            await asyncio.sleep(0.25)
            try:
                st = await self.status()
                return {
                    "ok": True,
                    "bytes_sent": len(elf_bytes),
                    "status": st,
                }
            except PS5InputError as exc:
                last_err = str(exc)

        raise PS5InputError(
            f"Payload sent ({len(elf_bytes)} bytes), but /api/status did not answer within 10s: {last_err}"
        )


class _TcpSession:
    def __init__(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        timeout_sec: float,
    ) -> None:
        self._reader = reader
        self._writer = writer
        self._timeout = timeout_sec

    async def send_cmd(self, cmd: str) -> str:
        self._writer.write(f"{cmd}\n".encode("ascii"))
        await asyncio.wait_for(self._writer.drain(), timeout=self._timeout)
        raw = await asyncio.wait_for(self._reader.readline(), timeout=self._timeout)
        if not raw:
            raise PS5InputError(f"ps5-inputd closed TCP connection after {cmd!r}")
        return raw.decode("utf-8", errors="replace").strip()

    async def send_ok(self, cmd: str) -> str:
        resp = await self.send_cmd(cmd)
        if resp == "OK" or resp.startswith("OK "):
            return resp
        raise PS5InputError(f"ps5-inputd error for {cmd!r}: {resp}")

    async def close(self) -> None:
        try:
            self._writer.close()
            await self._writer.wait_closed()
        except Exception:
            pass
