"""MCP Server (Streamable HTTP + stdio) for ps5-inputd (PS5 virtual DualSense)."""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import sys
from typing import Any, Literal

from mcp.server import MCPServer
from mcp.server.mcpserver.exceptions import ToolError
from mcp.types import ToolAnnotations

from . import __version__
from .client import (
    MAX_HOLD_MS,
    MIN_HOLD_MS,
    PS5InputClient,
    PS5InputError,
    TOUCH_MAX_X,
    TOUCH_MAX_Y,
    validate_button_combo,
)
from .config import (
    DEFAULT_MCP_HOST,
    DEFAULT_MCP_PATH,
    DEFAULT_MCP_PORT,
    DEFAULT_MCP_TRANSPORT,
    TargetRegistry,
)

INSTRUCTIONS = (
    "Control a jailbroken PlayStation 5 via a native virtual DualSense controller (/dev/hid) "
    "running ps5-inputd (Rust no_std on PS5_PayloadSDK, HTTP + TCP on port 9096). "
    "SECURITY GUARDRAIL: ps5-inputd locks out for 30 seconds after 5 failed PIN attempts. "
    "Never guess or brute-force PS5_INPUT_PIN; if authentication fails, stop immediately and ask "
    "the user to verify the 6-digit PIN from the PS5 toast or /data/ps5-input-mcp/pin.txt. "
    "Prefer ps5_press or ps5_play_macro for bounded inputs, or call ps5_release after ps5_hold."
)

READ = ToolAnnotations(readOnlyHint=True, destructiveHint=False, idempotentHint=True, openWorldHint=True)
ACTION = ToolAnnotations(readOnlyHint=False, destructiveHint=False, idempotentHint=False, openWorldHint=True)
IDEM_ACTION = ToolAnnotations(readOnlyHint=False, destructiveHint=False, idempotentHint=True, openWorldHint=True)

mcp = MCPServer("ps5-input-mcp", instructions=INSTRUCTIONS, version=__version__)


def _client_and_registry(target: str | None) -> tuple[PS5InputClient, TargetRegistry]:
    try:
        reg = TargetRegistry.from_env()
        cfg = reg.resolve(target)
    except ValueError as exc:
        raise ToolError(str(exc)) from None
    return PS5InputClient(cfg), reg


def _clamp_hold(ms: int, allow_zero: bool = False) -> int:
    if allow_zero and ms == 0:
        return 0
    if not (MIN_HOLD_MS <= ms <= MAX_HOLD_MS):
        raise ToolError(f"Duration must be between {MIN_HOLD_MS} and {MAX_HOLD_MS} ms (got {ms}).")
    return ms


def _axis_to_milli(value: float, axis: str) -> int:
    if not (-1.0 <= value <= 1.0):
        raise ToolError(f"Stick axis '{axis}' must be in [-1.0, 1.0] (got {value}).")
    return max(-1000, min(1000, round(value * 1000.0)))


@mcp.tool(annotations=READ)
async def ps5_input_status(run_probe: bool = False, target: str | None = None) -> str:
    """Check ps5-inputd health, firmware, Web UI URL, virtual DualSense state, and optional PROBE."""
    client, reg = _client_and_registry(target)
    try:
        st = await client.status()
        probe = await client.probe() if run_probe else None
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None

    return json.dumps(
        {
            "ok": True,
            "host": client.config.host,
            "port": client.config.port,
            "web_ui_url": client.config.base_url,
            "target": client.config.target_name,
            "multi_console": reg.is_multi_console,
            "configured_targets": reg.target_names,
            "status": st,
            "probe": probe,
        },
        indent=2,
    )


@mcp.tool(annotations=IDEM_ACTION)
async def ps5_input_deploy_payload(payload_path: str | None = None, target: str | None = None) -> str:
    """Upload ps5-inputd.elf to the PS5 elfldr (:9021) and wait until HTTP/TCP status responds."""
    client, _ = _client_and_registry(target)
    try:
        res = await client.deploy_payload(override_path=payload_path)
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["web_ui_url"] = client.config.base_url
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=IDEM_ACTION)
async def ps5_input_connect(user_id: str | None = None, target: str | None = None) -> str:
    """Attach the native virtual DualSense via /dev/hid bound directly to the signed-in user (no popup)."""
    client, _ = _client_and_registry(target)
    params = {"user_id": user_id.strip()} if user_id and user_id.strip() else None
    try:
        res = await client.http_request("POST", "/api/connect", params=params)
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=IDEM_ACTION)
async def ps5_input_disconnect(target: str | None = None) -> str:
    """Reset inputs to neutral and remove the virtual DualSense controller from /dev/hid."""
    client, _ = _client_and_registry(target)
    try:
        res = await client.http_request("POST", "/api/disconnect")
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=ACTION)
async def ps5_press(
    button: str,
    hold_ms: int = 80,
    repeat: int = 1,
    interval_ms: int = 120,
    target: str | None = None,
) -> str:
    """Press and release a DualSense button or '+' combo (e.g. 'CROSS', 'L1+R1', 'UP', 'OPTIONS', 'PS', 'TOUCHPAD')."""
    try:
        combo = validate_button_combo(button)
    except ValueError as exc:
        raise ToolError(str(exc)) from None
    hold_ms = _clamp_hold(hold_ms)
    repeat = max(1, min(30, repeat))
    interval_ms = max(0, min(5000, interval_ms))

    client, _ = _client_and_registry(target)
    last: dict[str, Any] = {}
    try:
        for idx in range(repeat):
            last = await client.http_request(
                "POST",
                "/api/press",
                params={"button": combo, "hold_ms": hold_ms},
            )
            if idx + 1 < repeat and interval_ms > 0:
                await asyncio.sleep(interval_ms / 1000.0)
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None

    return json.dumps(
        {
            "ok": True,
            "button": combo,
            "hold_ms": hold_ms,
            "repeat": repeat,
            "response": last,
            "target": client.config.target_name,
        },
        indent=2,
    )


@mcp.tool(annotations=ACTION)
async def ps5_hold(button: str, target: str | None = None) -> str:
    """Hold one or more DualSense buttons down until ps5_release is called (30s deadman safety)."""
    try:
        combo = validate_button_combo(button)
    except ValueError as exc:
        raise ToolError(str(exc)) from None
    client, _ = _client_and_registry(target)
    try:
        res = await client.http_request("POST", "/api/hold", params={"button": combo})
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=IDEM_ACTION)
async def ps5_release(button: str | None = None, target: str | None = None) -> str:
    """Release specific held buttons, or reset the entire virtual DualSense to neutral when omitted."""
    params: dict[str, Any] | None = None
    if button is not None and button.strip():
        try:
            params = {"button": validate_button_combo(button)}
        except ValueError as exc:
            raise ToolError(str(exc)) from None
    client, _ = _client_and_registry(target)
    try:
        res = await client.http_request("POST", "/api/release", params=params)
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=ACTION)
async def ps5_stick(
    stick: Literal["left", "right"],
    x: float,
    y: float,
    duration_ms: int = 0,
    target: str | None = None,
) -> str:
    """Move left or right analog stick in normalized [-1.0, 1.0]. Auto-recenters if duration_ms > 0."""
    if stick not in ("left", "right"):
        raise ToolError(f"stick must be 'left' or 'right' (got {stick!r}).")
    xm = _axis_to_milli(x, "x")
    ym = _axis_to_milli(y, "y")
    dur = _clamp_hold(duration_ms, allow_zero=True)

    client, _ = _client_and_registry(target)
    try:
        res = await client.http_request(
            "POST",
            "/api/stick",
            params={"stick": stick, "x": xm, "y": ym, "duration_ms": dur},
        )
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=ACTION)
async def ps5_trigger(
    trigger: Literal["l2", "r2"],
    value: float,
    duration_ms: int = 0,
    target: str | None = None,
) -> str:
    """Pull analog trigger l2 or r2 in [0.0, 1.0]. Releases automatically if duration_ms > 0."""
    if trigger not in ("l2", "r2"):
        raise ToolError(f"trigger must be 'l2' or 'r2' (got {trigger!r}).")
    if not (0.0 <= value <= 1.0):
        raise ToolError(f"value must be in [0.0, 1.0] (got {value}).")
    raw_val = max(0, min(255, round(value * 255.0)))
    dur = _clamp_hold(duration_ms, allow_zero=True)

    client, _ = _client_and_registry(target)
    try:
        res = await client.http_request(
            "POST",
            "/api/trigger",
            params={"trigger": trigger, "value": raw_val, "duration_ms": dur},
        )
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=ACTION)
async def ps5_touch(
    mode: Literal["tap", "swipe", "set", "release"] = "tap",
    x: int = 960,
    y: int = 540,
    end_x: int | None = None,
    end_y: int | None = None,
    duration_ms: int = 120,
    steps: int = 10,
    finger_id: int = 1,
    target: str | None = None,
) -> str:
    """Interact with the DualSense capacitive touchpad (1920x1080): tap, swipe, set, or release."""
    if not (0 <= x <= TOUCH_MAX_X and 0 <= y <= TOUCH_MAX_Y):
        raise ToolError(f"Touch coordinates out of range (max {TOUCH_MAX_X}x{TOUCH_MAX_Y}).")
    fid = max(0, min(127, finger_id))
    dur = max(10, min(5000, duration_ms))
    client, _ = _client_and_registry(target)

    try:
        if mode == "release":
            res = await client.http_request("POST", "/api/touch", params={"count": 0})
        elif mode == "set":
            res = await client.http_request(
                "POST", "/api/touch", params={"count": 1, "id1": fid, "x1": x, "y1": y}
            )
        elif mode == "tap":
            await client.http_request(
                "POST", "/api/touch", params={"count": 1, "id1": fid, "x1": x, "y1": y}
            )
            await asyncio.sleep(dur / 1000.0)
            res = await client.http_request("POST", "/api/touch", params={"count": 0})
        elif mode == "swipe":
            tx = x if end_x is None else end_x
            ty = y if end_y is None else end_y
            if not (0 <= tx <= TOUCH_MAX_X and 0 <= ty <= TOUCH_MAX_Y):
                raise ToolError(f"Swipe end coordinates out of range (max {TOUCH_MAX_X}x{TOUCH_MAX_Y}).")
            n_steps = max(2, min(60, steps))
            step_s = max(0.005, (dur / n_steps) / 1000.0)
            session = await client.open_tcp_session()
            try:
                for i in range(n_steps + 1):
                    t = i / n_steps
                    cx = round(x + (tx - x) * t)
                    cy = round(y + (ty - y) * t)
                    await session.send_ok(f"TOUCH 1 {fid} {cx} {cy}")
                    if i < n_steps:
                        await asyncio.sleep(step_s)
                resp = await session.send_ok("TOUCH 0")
                res = {"ok": True, "mode": "swipe", "from": [x, y], "to": [tx, ty], "response": resp}
            finally:
                await session.close()
        else:
            raise ToolError(f"Unsupported touch mode: {mode!r}")
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None

    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=ACTION)
async def ps5_motion(
    rest: bool = False,
    gyro: list[float] | None = None,
    accel: list[float] | None = None,
    orientation: list[float] | None = None,
    target: str | None = None,
) -> str:
    """Set DualSense IMU motion sensors (gyro rad/s, accel g, optional quaternion orientation)."""
    if rest:
        params: dict[str, Any] = {
            "gx": 0,
            "gy": 0,
            "gz": 0,
            "ax": 0,
            "ay": 1000,
            "az": 0,
            "qx": 0,
            "qy": 0,
            "qz": 0,
            "qw": 1000,
        }
    else:
        g = gyro if gyro is not None else [0.0, 0.0, 0.0]
        a = accel if accel is not None else [0.0, 1.0, 0.0]
        if len(g) != 3 or len(a) != 3:
            raise ToolError("gyro and accel must be 3-element float lists.")
        params = {
            "gx": round(g[0] * 1000),
            "gy": round(g[1] * 1000),
            "gz": round(g[2] * 1000),
            "ax": round(a[0] * 1000),
            "ay": round(a[1] * 1000),
            "az": round(a[2] * 1000),
        }
        if orientation is not None:
            if len(orientation) != 4:
                raise ToolError("orientation must be a 4-element quaternion [x, y, z, w].")
            params.update(
                {
                    "qx": round(orientation[0] * 1000),
                    "qy": round(orientation[1] * 1000),
                    "qz": round(orientation[2] * 1000),
                    "qw": round(orientation[3] * 1000),
                }
            )

    client, _ = _client_and_registry(target)
    try:
        res = await client.http_request("POST", "/api/motion", params=params)
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None
    res["target"] = client.config.target_name
    return json.dumps(res, indent=2)


@mcp.tool(annotations=ACTION)
async def ps5_play_macro(
    steps: list[dict[str, Any]],
    release_at_end: bool = True,
    target: str | None = None,
) -> str:
    """Execute a deterministic sequence of input steps over a single persistent TCP session."""
    if not steps or len(steps) > 128:
        raise ToolError("steps must contain between 1 and 128 actions.")

    client, _ = _client_and_registry(target)
    executed: list[str] = []
    try:
        session = await client.open_tcp_session()
    except PS5InputError as exc:
        raise ToolError(str(exc)) from None

    try:
        for idx, step in enumerate(steps):
            action = str(step.get("action") or "").strip().lower()
            if action == "wait":
                ms = int(step.get("ms", step.get("duration_ms", 0)))
                ms = max(0, min(10_000, ms))
                await asyncio.sleep(ms / 1000.0)
                executed.append(f"wait:{ms}ms")
            elif action == "press":
                combo = validate_button_combo(str(step.get("button") or ""))
                hold = _clamp_hold(int(step.get("hold_ms", 80)))
                executed.append(await session.send_ok(f"PRESS {combo} {hold}"))
            elif action == "hold":
                combo = validate_button_combo(str(step.get("button") or ""))
                executed.append(await session.send_ok(f"HOLD {combo}"))
            elif action == "release":
                raw_btn = step.get("button")
                if raw_btn and str(raw_btn).strip():
                    combo = validate_button_combo(str(raw_btn))
                    executed.append(await session.send_ok(f"RELEASE {combo}"))
                else:
                    executed.append(await session.send_ok("RELEASE"))
            elif action == "stick":
                side = str(step.get("stick") or "").strip().lower()
                if side not in ("left", "right"):
                    raise ToolError(f"step[{idx}] invalid stick {side!r}")
                xm = _axis_to_milli(float(step["x"]), "x")
                ym = _axis_to_milli(float(step["y"]), "y")
                dur = _clamp_hold(int(step.get("duration_ms", 0)), allow_zero=True)
                cmd = f"STICK {side} {xm} {ym} {dur}" if dur > 0 else f"STICK {side} {xm} {ym}"
                executed.append(await session.send_ok(cmd))
            elif action == "trigger":
                side = str(step.get("trigger") or "").strip().lower()
                if side not in ("l2", "r2"):
                    raise ToolError(f"step[{idx}] invalid trigger {side!r}")
                val_f = float(step["value"])
                if not (0.0 <= val_f <= 1.0):
                    raise ToolError(f"step[{idx}] trigger value must be in [0, 1]")
                val = max(0, min(255, round(val_f * 255.0)))
                dur = _clamp_hold(int(step.get("duration_ms", 0)), allow_zero=True)
                cmd = f"TRIGGER {side} {val} {dur}" if dur > 0 else f"TRIGGER {side} {val}"
                executed.append(await session.send_ok(cmd))
            elif action == "touch":
                tx = int(step.get("x", 960))
                ty = int(step.get("y", 540))
                if not (0 <= tx <= TOUCH_MAX_X and 0 <= ty <= TOUCH_MAX_Y):
                    raise ToolError(f"step[{idx}] touch coordinates out of range")
                dur = max(10, min(5000, int(step.get("duration_ms", 80))))
                await session.send_ok(f"TOUCH 1 1 {tx} {ty}")
                await asyncio.sleep(dur / 1000.0)
                executed.append(await session.send_ok("TOUCH 0"))
            else:
                raise ToolError(f"step[{idx}] unknown action {action!r}")

        if release_at_end:
            await session.send_ok("RELEASE")
    except (PS5InputError, ValueError, KeyError) as exc:
        raise ToolError(str(exc)) from None
    finally:
        await session.close()

    return json.dumps(
        {
            "ok": True,
            "steps_executed": len(executed),
            "release_at_end": release_at_end,
            "results": executed,
            "target": client.config.target_name,
        },
        indent=2,
    )


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="ps5-input-mcp",
        description="MCP server (Streamable HTTP + stdio) for ps5-inputd virtual DualSense on PS5.",
    )
    parser.add_argument(
        "--transport",
        choices=["streamable-http", "stdio"],
        default=os.environ.get("PS5_MCP_TRANSPORT", DEFAULT_MCP_TRANSPORT),
        help="MCP transport mode (default: streamable-http, or PS5_MCP_TRANSPORT).",
    )
    parser.add_argument(
        "--host",
        default=os.environ.get("PS5_MCP_HOST", DEFAULT_MCP_HOST),
        help="Bind host for streamable-http (default: 127.0.0.1).",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=int(os.environ.get("PS5_MCP_PORT", str(DEFAULT_MCP_PORT))),
        help="Bind port for streamable-http (default: 8796).",
    )
    parser.add_argument(
        "--path",
        default=os.environ.get("PS5_MCP_PATH", DEFAULT_MCP_PATH),
        help="HTTP mount path for streamable-http (default: /mcp).",
    )
    parser.add_argument(
        "--stateless",
        action="store_true",
        default=os.environ.get("PS5_MCP_STATELESS", "").lower() in ("1", "true", "yes"),
        help="Enable stateless Streamable HTTP mode.",
    )
    parser.add_argument(
        "--json-response",
        action="store_true",
        default=os.environ.get("PS5_MCP_JSON_RESPONSE", "").lower() in ("1", "true", "yes"),
        help="Return application/json instead of SSE streams for Streamable HTTP tool replies.",
    )
    parser.add_argument("--version", "-V", action="version", version=f"ps5-input-mcp {__version__}")
    return parser


def main(argv: list[str] | None = None) -> None:
    args = build_arg_parser().parse_args(argv)
    if args.transport == "stdio":
        mcp.run(transport="stdio")
        return

    print(
        f"ps5-input-mcp v{__version__} listening on http://{args.host}:{args.port}{args.path} "
        f"(Streamable HTTP)",
        file=sys.stderr,
        flush=True,
    )
    mcp.run(
        transport="streamable-http",
        host=args.host,
        port=args.port,
        streamable_http_path=args.path,
        stateless_http=args.stateless,
        json_response=args.json_response,
    )


if __name__ == "__main__":
    main()
