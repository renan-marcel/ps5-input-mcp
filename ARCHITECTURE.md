# Arquitetura — `ps5-input-mcp` (v0.2.0)

## Visão Geral

```text
[Agente de IA / Cliente MCP]
       |
       |  MCP Streamable HTTP (POST/GET http://127.0.0.1:8796/mcp)  [ou --transport stdio]
       v
[ps5-input-mcp (Python 3.11+ · mcp>=2.4 MCPServer)]
       |
       |-- HTTP/1.1 REST (/api/* + header X-PIN)  --> ações pontuais e status
       |-- TCP persistente (AUTH + comandos)      --> macros e swipes contínuos
       |-- TCP raw :9021 (elfldr)                 --> deploy opcional do .elf
       v
[ps5-inputd.elf (PS5 · Rust no_std + PS5_PayloadSDK · porta 9096)]
       |
       |-- GET /          --> Web Virtual DualSense UI (navegador PC / celular)
       |-- /dev/hid       --> IOCTL_ADD / IOCTL_INSERT (long/short) / IOCTL_DELETE
       |-- /user/home/    --> auto-descoberta do user_id logado (zero popup)
       +-- /data/ps5-input-mcp/pin.txt (0600)
```

## Componentes

### 1. `crates/protocol` (`#![no_std]` Rust)
- `auth.rs`: comparação em tempo constante (`constant_time_eq`) e `AuthGuard` (5 erros -> lockout de 30s).
- `pad.rs`: bitmasks `ScePadButton`, mapeamento normalizado de analógicos, descritor `0xA8` e bloco HID `0xA8`.
- `command.rs`: parser zero-allocation de comandos TCP ASCII.
- `http.rs`: detector e parser HTTP/1.1 zero-allocation (`GET /`, `GET /api/status`, `GET /api/probe`, `POST /api/*`, header `X-PIN` e decodificação de query params).

### 2. `payload/` (`ps5-inputd.elf`, `#![no_std]` Rust + `renan-marcel/PS5_PayloadSDK`)
- Compilado para `x86_64-unknown-freebsd` (`staticlib`, `-D warnings`) e linkado por `prospero-clang` com `-lps5platform -lkernel_sys` + `c_shim/sys_shim.c` (`-Wall -Wextra -Werror`).
- Detecta automaticamente na primeira linha de cada conexão TCP na porta `9096` se o cliente fala **HTTP/1.1** (navegador ou REST client) ou **TCP ASCII persistente** (macros de baixa latência).
- Embute a interface web (`src/web_ui.html` via `include_str!`), garantindo zero arquivos externos no SSD do PS5.
- Deadman timer de 30s + `Drop` garantido com `IOCTL_DELETE` (`0x80104850`) em desconexão, `SHUTDOWN`, `SIGTERM` ou `SIGINT`.

### 3. `mcp/` (`ps5-input-mcp`, Python `mcp>=2.4,<3`)
- Usa `MCPServer` do SDK oficial MCP v2 com transporte padrão **Streamable HTTP** (`http://127.0.0.1:8796/mcp`), além de `--transport stdio`.
- `config.py`: modo simples (`PS5_HOST` + `PS5_INPUT_PIN`) e multi-console opcional (`PS5_TARGETS` / `PS5_TARGETS_FILE`).
- `client.py`: cliente assíncrono `httpx` para `/api/*` + `asyncio` TCP persistente para `ps5_play_macro` e `swipe` + deploy raw para `elfldr` (`:9021`).
