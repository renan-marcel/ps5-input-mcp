"""Real Streamable HTTP (/mcp) transport integration tests using MCPServer ASGI app."""

from __future__ import annotations

import json

import httpx
import pytest

from ps5_input_mcp.server import mcp
from test_protocol import MockPS5InputDaemon


@pytest.mark.asyncio
async def test_streamable_http_initialize_list_and_call(monkeypatch: pytest.MonkeyPatch) -> None:
    daemon = MockPS5InputDaemon(pin="555123")
    await daemon.start()
    try:
        monkeypatch.setenv("PS5_HOST", "127.0.0.1")
        monkeypatch.setenv("PS5_INPUT_PORT", str(daemon.port))
        monkeypatch.setenv("PS5_INPUT_PIN", "555123")
        monkeypatch.delenv("PS5_TARGETS", raising=False)
        monkeypatch.delenv("PS5_TARGETS_FILE", raising=False)

        app = mcp.streamable_http_app(
            streamable_http_path="/mcp",
            stateless_http=True,
            json_response=True,
        )

        headers = {
            "Accept": "application/json, text/event-stream",
            "Content-Type": "application/json",
        }

        async with app.router.lifespan_context(app):
            transport = httpx.ASGITransport(app=app)
            async with httpx.AsyncClient(transport=transport, base_url="http://127.0.0.1:8796") as client:
                # 1. Initialize over Streamable HTTP POST /mcp
                init_resp = await client.post(
                    "/mcp",
                    headers=headers,
                    json={
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "initialize",
                        "params": {
                            "protocolVersion": "2025-03-26",
                            "capabilities": {},
                            "clientInfo": {"name": "pytest-client", "version": "1.0"},
                        },
                    },
                )
                assert init_resp.status_code == 200, init_resp.text
                init_data = init_resp.json()
                assert init_data["result"]["serverInfo"]["name"] == "ps5-input-mcp"

                # 2. List tools over Streamable HTTP
                list_resp = await client.post(
                    "/mcp",
                    headers=headers,
                    json={"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
                )
                assert list_resp.status_code == 200
                tools = list_resp.json()["result"]["tools"]
                tool_names = {t["name"] for t in tools}
                assert "ps5_press" in tool_names
                assert "ps5_play_macro" in tool_names
                assert len(tools) == 12

                # 3. Call ps5_press over Streamable HTTP -> hits MockPS5InputDaemon HTTP API
                call_resp = await client.post(
                    "/mcp",
                    headers=headers,
                    json={
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "tools/call",
                        "params": {
                            "name": "ps5_press",
                            "arguments": {"button": "CROSS", "hold_ms": 20},
                        },
                    },
                )
                assert call_resp.status_code == 200, call_resp.text
                call_data = call_resp.json()["result"]
                assert call_data.get("isError") is not True
                payload = json.loads(call_data["content"][0]["text"])
                assert payload["ok"] is True
                assert payload["button"] == "CROSS"
                assert daemon.connected is True
    finally:
        await daemon.stop()
