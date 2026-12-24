"""Verify the native Rust no_std MCP Streamable HTTP endpoint (`POST /mcp`)
directly against the official Python MCP SDK `streamable_http_client` + `ClientSession`."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import httpx
import pytest
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

from ps5_input_mcp import __version__

REPO_ROOT = Path(__file__).resolve().parents[2]


def _find_cargo() -> str:
    found = shutil.which("cargo")
    if found:
        return found
    home_cargo = Path.home() / ".cargo" / "bin" / ("cargo.exe" if os.name == "nt" else "cargo")
    if home_cargo.is_file():
        return str(home_cargo)
    raise RuntimeError("cargo not found in PATH or ~/.cargo/bin")


@pytest.mark.asyncio
async def test_official_mcp_client_against_native_rust_ps5_endpoint() -> None:
    cargo = _find_cargo()
    build = subprocess.run(
        [cargo, "build", "--example", "mock_ps5_mcp", "-p", "ps5-input-protocol"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    assert build.returncode == 0, build.stderr

    bin_name = "mock_ps5_mcp.exe" if os.name == "nt" else "mock_ps5_mcp"
    exe = REPO_ROOT / "target" / "debug" / "examples" / bin_name
    proc = subprocess.Popen(
        [str(exe), "654321"],
        cwd=REPO_ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        assert proc.stdout is not None
        ready_line = proc.stdout.readline().strip()
        assert ready_line.startswith("READY "), f"unexpected startup: {ready_line!r}"
        port = int(ready_line.split()[1])
        mcp_url = f"http://127.0.0.1:{port}/mcp"

        # 1. Missing PIN returns 401 without locking out
        async with httpx.AsyncClient() as raw_http:
            unauth = await raw_http.post(
                mcp_url,
                json={"jsonrpc": "2.0", "id": 1, "method": "ping"},
            )
            assert unauth.status_code == 401
            assert unauth.json()["error"] == "pin_required"

        # 2. Full official MCP SDK Streamable HTTP ClientSession with Authorization: Bearer PIN
        async with httpx.AsyncClient(headers={"Authorization": "Bearer 654321"}) as http_client:
            async with streamable_http_client(mcp_url, http_client=http_client) as (
                read_stream,
                write_stream,
            ):
                async with ClientSession(read_stream, write_stream) as session:
                    init = await session.initialize()
                    assert init.server_info.name == "ps5-inputd"
                    assert init.server_info.version == __version__

                    listed = await session.list_tools()
                    names = {t.name for t in listed.tools}
                    assert len(listed.tools) == 11
                    assert {"ps5_input_status", "ps5_press", "ps5_play_macro", "ps5_stick"} <= names

                    res_status = await session.call_tool("ps5_input_status", {"run_probe": True})
                    assert not res_status.is_error
                    st_payload = json.loads(res_status.content[0].text)
                    assert st_payload["ok"] is True
                    assert st_payload["probe"] is True

                    res_press = await session.call_tool(
                        "ps5_press", {"button": "CROSS+L1", "hold_ms": 40, "repeat": 2}
                    )
                    assert not res_press.is_error
                    pr_payload = json.loads(res_press.content[0].text)
                    assert pr_payload["mask"] == "00004400"
                    assert pr_payload["repeat"] == 2

                    res_macro = await session.call_tool(
                        "ps5_play_macro",
                        {
                            "steps": [
                                {"action": "press", "button": "UP", "hold_ms": 20},
                                {"action": "wait", "ms": 10},
                                {"action": "stick", "stick": "left", "x": 1.0, "y": -0.5, "duration_ms": 20},
                            ],
                            "release_at_end": True,
                        },
                    )
                    assert not res_macro.is_error
                    mc_payload = json.loads(res_macro.content[0].text)
                    assert mc_payload["steps_executed"] == 3
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
