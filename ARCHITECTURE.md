# Arquitetura — `ps5-input-mcp` (v0.4.0 · powered by `ps5-mcp-core`)

## Visão Geral: O PS5 como Servidor MCP Streamable HTTP

```text
[Agente de IA: Claude / Codex / Antigravity / Cursor / VS Code]
       |
       |  MCP Streamable HTTP 2025-03-26 direto no console
       |  POST http://IP_DO_PS5:9096/mcp  (Header: Authorization: Bearer <PIN> ou X-PIN: <PIN>)
       v
[ps5-inputd.elf (PS5 · Rust no_std + PS5_PayloadSDK · porta 9096)]
       |
       |-- POST/GET/DELETE /mcp  --> Servidor MCP Streamable HTTP nativo (11 tools)
       |-- GET /                 --> Controle DualSense Virtual Web (PC / celular)
       |-- GET/POST /api/*       --> REST API leve com X-PIN / Bearer
       |-- Raw TCP ASCII         --> Protocolo persistente de baixíssima latência
       |-- /dev/hid              --> IOCTL_ADD / IOCTL_INSERT (long/short) / IOCTL_DELETE
       |-- /user/home/<hex>      --> Auto-bind do usuário logado (zero popup)
       +-- /data/ps5-input-mcp/pin.txt (0600, lockout 30s após 5 erros)
```

## Módulos

### 1. `crates/protocol` (`#![no_std]` Rust, zero alocação)
- `auth.rs`: comparação em tempo constante (`constant_time_eq`) e `AuthGuard` (5 erros -> lockout 30s).
- `pad.rs`: bitmasks `ScePadButton`, mapeamento normalizado de analógicos (`-1000..1000` -> `0..255`), descritor `0xA8` e bloco HID `0xA8`.
- `command.rs`: parser zero-allocation de comandos TCP ASCII.
- `http.rs`: parser HTTP/1.1 (`GET`, `POST`, `DELETE`, `OPTIONS`, `HEAD`), detecção de `/mcp`, `/`, `/api/*`, extração de `X-PIN` / `Authorization: Bearer` e `Content-Length`.
- `mcp_json.rs`: scanner JSON zero-allocation, parser de envelopes JSON-RPC 2.0 (`initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`), catálogo estático `MCP_TOOLS_JSON` (11 tools com JSON Schemas e `ToolAnnotations`) e parser de macros (`ps5_play_macro`).

### 2. `payload/` (`ps5-inputd.elf`, `#![no_std]` Rust + `renan-marcel/PS5_PayloadSDK`)
- `src/mcp_http.rs`: implementa a especificação **MCP Streamable HTTP (`2025-03-26`)** diretamente no console:
  - `POST /mcp` com `initialize`, `ping`, `tools/list`, `tools/call` -> `200 OK` (`application/json`).
  - Notificações sem `id` (`notifications/initialized`, etc.) -> `202 Accepted`.
  - `GET /mcp` -> `405 Method Not Allowed` (`Allow: POST, DELETE, OPTIONS`, conforme spec para servidores sem push SSE no GET).
  - `DELETE /mcp` -> `204 No Content`.
  - `OPTIONS /mcp` -> `204 No Content` com cabeçalhos CORS.
  - Requisição sem header de PIN -> `401 Unauthorized` sem contabilizar tentativa de brute-force; PIN incorreto contabiliza até 5 erros (`401` -> `429` por 30s).
- `src/hid.rs`: ciclo de vida do DualSense virtual no `/dev/hid` com fallback automático FW `5.xx–13.xx` / `4.xx`, deadman de 30s e `IOCTL_DELETE` garantido via `Drop`/sinais.
- `c_shim/sys_shim.c`: fina camada C (`-Wall -Wextra -Werror`) contra headers do SDK (`socket`, `poll`, `recv_exact`, `ioctl`, `dirent`, `sigaction`, `sysctl`, `arc4random_buf`).

### 3. `mcp/` (Bridge Python Opcional + Suíte de Validação com Cliente MCP Oficial)
- Mantém um servidor Python opcional (`mcp>=2.4,<3`) para clientes estritamente `stdio`, roteamento multi-console (`PS5_TARGETS`) e `ps5_input_deploy_payload` (`elfldr :9021`).
- Inclui `mcp/tests/test_native_ps5_mcp.py`, que testa o **cliente oficial `mcp.client.streamable_http.streamable_http_client` + `ClientSession`** falando diretamente com o motor Rust `no_std` `/mcp`!
