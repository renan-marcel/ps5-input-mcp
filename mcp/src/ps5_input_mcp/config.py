"""Environment configuration and optional multi-console target registry."""

from __future__ import annotations

import json
import os
from dataclasses import dataclass
from pathlib import Path
from typing import Mapping

DEFAULT_INPUT_PORT = 9096
DEFAULT_ELFLDR_PORT = 9021
DEFAULT_MCP_HOST = "127.0.0.1"
DEFAULT_MCP_PORT = 8796
DEFAULT_MCP_PATH = "/mcp"
DEFAULT_MCP_TRANSPORT = "streamable-http"


@dataclass(frozen=True)
class TargetConfig:
    host: str
    port: int = DEFAULT_INPUT_PORT
    elfldr_port: int = DEFAULT_ELFLDR_PORT
    pin: str | None = None
    payload_path: str | None = None
    target_name: str | None = None

    @property
    def base_url(self) -> str:
        return f"http://{self.host}:{self.port}"


def _parse_port(raw: str | None, default: int, name: str) -> int:
    if raw is None or not raw.strip():
        return default
    try:
        port = int(raw.strip())
    except ValueError as exc:
        raise ValueError(f"Invalid port in {name}: {raw!r}") from exc
    if not (1 <= port <= 65535):
        raise ValueError(f"Port out of range in {name}: {port}")
    return port


class TargetRegistry:
    """Resolves either classic single-console env or optional PS5_TARGETS / PS5_TARGETS_FILE."""

    def __init__(
        self,
        single: TargetConfig | None,
        targets: dict[str, TargetConfig],
        default_target: str | None,
    ) -> None:
        self._single = single
        self._targets = targets
        self._default_target = default_target

    @classmethod
    def from_env(cls, env: Mapping[str, str] | None = None) -> TargetRegistry:
        source = os.environ if env is None else env
        default_port = _parse_port(source.get("PS5_INPUT_PORT"), DEFAULT_INPUT_PORT, "PS5_INPUT_PORT")
        default_elfldr = _parse_port(source.get("PS5_ELFLDR_PORT"), DEFAULT_ELFLDR_PORT, "PS5_ELFLDR_PORT")
        default_payload = (source.get("PS5_PAYLOAD_PATH") or "").strip() or None

        raw_targets = (source.get("PS5_TARGETS") or "").strip()
        targets_file = (source.get("PS5_TARGETS_FILE") or "").strip()

        if raw_targets or targets_file:
            if not raw_targets:
                raw_targets = Path(targets_file).read_text(encoding="utf-8")
            try:
                parsed = json.loads(raw_targets)
            except json.JSONDecodeError as exc:
                raise ValueError(f"Invalid PS5_TARGETS JSON: {exc}") from exc
            if not isinstance(parsed, dict) or not parsed:
                raise ValueError("PS5_TARGETS must be a non-empty JSON object mapping target names to configs")

            targets: dict[str, TargetConfig] = {}
            for name, entry in parsed.items():
                if not isinstance(entry, dict):
                    raise ValueError(f"Target {name!r} must be a JSON object")
                host = str(entry.get("host") or "").strip()
                if not host:
                    raise ValueError(f"Target {name!r} is missing 'host'")
                port = _parse_port(
                    str(entry["port"]) if entry.get("port") is not None else None,
                    default_port,
                    f"{name}.port",
                )
                elfldr_port = _parse_port(
                    str(entry["elfldr_port"]) if entry.get("elfldr_port") is not None else None,
                    default_elfldr,
                    f"{name}.elfldr_port",
                )
                pin = str(entry["pin"]).strip() if entry.get("pin") else None
                payload_path = str(entry["payload_path"]).strip() if entry.get("payload_path") else default_payload
                targets[name] = TargetConfig(
                    host=host,
                    port=port,
                    elfldr_port=elfldr_port,
                    pin=pin,
                    payload_path=payload_path,
                    target_name=name,
                )

            default_target = (source.get("PS5_DEFAULT_TARGET") or "").strip() or None
            if default_target and default_target not in targets:
                raise ValueError(
                    f"PS5_DEFAULT_TARGET {default_target!r} not found in configured targets {sorted(targets)}"
                )
            return cls(single=None, targets=targets, default_target=default_target)

        host = (source.get("PS5_HOST") or "").strip()
        single = None
        if host:
            pin = (source.get("PS5_INPUT_PIN") or "").strip() or None
            single = TargetConfig(
                host=host,
                port=default_port,
                elfldr_port=default_elfldr,
                pin=pin,
                payload_path=default_payload,
                target_name=None,
            )
        return cls(single=single, targets={}, default_target=None)

    @property
    def is_multi_console(self) -> bool:
        return bool(self._targets)

    @property
    def target_names(self) -> list[str]:
        return sorted(self._targets.keys())

    def resolve(self, target: str | None = None) -> TargetConfig:
        req = target.strip() if target else None
        if self.is_multi_console:
            if req:
                if req not in self._targets:
                    raise ValueError(
                        f"Unknown target {req!r}. Configured targets: {', '.join(self.target_names)}"
                    )
                return self._targets[req]
            if self._default_target:
                return self._targets[self._default_target]
            if len(self._targets) == 1:
                return next(iter(self._targets.values()))
            raise ValueError(
                f"Multiple consoles configured ({', '.join(self.target_names)}); "
                "pass 'target' or set PS5_DEFAULT_TARGET."
            )

        if req:
            raise ValueError(
                f"Target {req!r} requested, but multi-console mode is not enabled "
                "(configure PS5_TARGETS or PS5_TARGETS_FILE)."
            )
        if self._single is None:
            raise ValueError("PS5_HOST is not set (configure PS5_HOST or PS5_TARGETS).")
        return self._single
