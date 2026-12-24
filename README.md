# ps5-input-mcp

Controle DualSense virtual nativo para PS5 desbloqueado: **payload em Rust (`no_std` sobre [`renan-marcel/PS5_PayloadSDK`](https://github.com/renan-marcel/PS5_PayloadSDK)) com API HTTP + Controle Web no navegador**, acompanhado de **servidor MCP em Python (`mcp>=2.4`) com suporte nativo a Streamable HTTP (`/mcp`) e `stdio`**.

Parte da [**PS5 MCP Suite**](https://renan-marcel.github.io/ps5-mcp-suite/) (`ps5launcher` + `ps5-screen-mcp` + `ps5debug-mcp` + `ps5-input-mcp`).

## Destaques

- **Payload 100% Rust no PS5 (`ps5-inputd.elf`)**:
  - Construído em `#![no_std]` Rust sobre [`renan-marcel/PS5_PayloadSDK`](https://github.com/renan-marcel/PS5_PayloadSDK) (`ps5-platform` + `ps5-sys`).
  - Injeta DualSense virtual nativo via `/dev/hid` associado ao usuário logado em `/user/home/<hex>` (**sem modal "Quem está usando este controle?"**).
  - Fallback automático multi-firmware: `IOCTL_INSERT` (`0x8018482C`, FW `5.xx–13.xx`) e `IOCTL_INSERT_SHORT` (`0x8010482C`, FW `4.xx`).
  - **Dual-protocolo na porta `9096`**:
    - **HTTP/1.1 + Controle DualSense Web (`http://IP_DO_PS5:9096`)**: abra no navegador do PC ou celular para controlar o PS5 em tempo real (D-pad, botões, analógicos arrastáveis e touchpad).
    - **REST API (`/api/*` com header `X-PIN`)** + **TCP persistente** (usado por `ps5_play_macro` para latência mínima).
  - **Segurança no padrão da suíte**: PIN aleatório de 6 dígitos em `/data/ps5-input-mcp/pin.txt` (`0600`), lockout de **30s após 5 erros** (`HTTP 429`), **deadman timer de 30s**, `--quiet` / `/data/ps5-input-mcp/quiet` e `IOCTL_DELETE` garantido em desconexão/`SIGTERM`.
- **Servidor MCP em Python com Streamable HTTP (`ps5-input-mcp`)**:
  - SDK oficial `mcp>=2.4,<3` (`MCPServer`), rodando por padrão em **Streamable HTTP** (`http://127.0.0.1:8796/mcp`), com modo `--transport stdio` também disponível.
  - Suporte opcional e parametrizado a múltiplos consoles (`PS5_TARGETS` / `PS5_TARGETS_FILE`).

## Ferramentas MCP

| Tool | Descrição |
| :--- | :--- |
| `ps5_input_status` | Consulta `/api/status` (versão, firmware, URL da UI web, estado do DualSense) e opcionalmente `/api/probe`. |
| `ps5_input_deploy_payload` | Envia `ps5-inputd.elf` ao `elfldr` (`:9021`) e aguarda `/api/status` responder. |
| `ps5_input_connect` | Conecta o DualSense virtual (`/dev/hid`) sem exibir popup de usuário. |
| `ps5_input_disconnect` | Reseta entradas para neutro e remove o controle virtual do `/dev/hid`. |
| `ps5_press` | Pressiona e solta botão ou combo (`CROSS`, `L1+R1`, `OPTIONS`, `PS`, `TOUCHPAD`, etc.). |
| `ps5_hold` | Mantém um ou mais botões pressionados até `ps5_release` (deadman de 30s). |
| `ps5_release` | Solta botões específicos ou zera o controle inteiro para neutro. |
| `ps5_stick` | Move analógico `left` ou `right` em `[-1.0, 1.0]` com `duration_ms` opcional. |
| `ps5_trigger` | Aciona gatilho `l2` ou `r2` em `[0.0, 1.0]` com `duration_ms` opcional. |
| `ps5_touch` | Interage com o touchpad (`1920x1080`): `tap`, `swipe`, `set` ou `release`. |
| `ps5_motion` | Define giroscópio (`rad/s`), acelerômetro (`g`) e orientação (quaternion) ou `rest: true`. |
| `ps5_play_macro` | Executa uma sequência determinística de passos em uma única sessão TCP persistente. |

## Instalação Rápida

### 1. Enviar `ps5-inputd.elf` ao PS5

Baixe `ps5-inputd.elf` da [última Release](https://github.com/renan-marcel/ps5-input-mcp/releases/latest) e envie para o `elfldr` (porta `9021`):

```bash
nc -q 0 IP_DO_PS5 9021 < ps5-inputd.elf
```

- O PS5 mostra uma notificação com a porta (`9096`) e o **PIN de 6 dígitos** (salvo em `/data/ps5-input-mcp/pin.txt`).
- Abra **`http://IP_DO_PS5:9096`** no navegador para usar o **DualSense Virtual Web** diretamente!

### 2. Instalar o servidor MCP Python (uma vez)

```shell
uv tool install https://github.com/renan-marcel/ps5-input-mcp/releases/download/v0.2.0/ps5_input_mcp-0.2.0-py3-none-any.whl
uv tool update-shell
```

### 3. Executar em Streamable HTTP (padrão)

```powershell
$env:PS5_HOST = "IP_DO_PS5"
$env:PS5_INPUT_PIN = "SEU_PIN"
ps5-input-mcp
# Listening on http://127.0.0.1:8796/mcp (Streamable HTTP)
```

Opções úteis: `--host 127.0.0.1 --port 8796 --path /mcp --stateless --json-response` (ou via variáveis `PS5_MCP_HOST`, `PS5_MCP_PORT`, `PS5_MCP_PATH`, `PS5_MCP_TRANSPORT`).

### 4. Conectar o seu cliente MCP

#### Streamable HTTP (Claude Code / Codex / Antigravity / Cursor)

```shell
# Claude Code (Streamable HTTP)
claude mcp add --transport http ps5-input http://127.0.0.1:8796/mcp
```

```json
{
  "mcpServers": {
    "ps5-input": {
      "url": "http://127.0.0.1:8796/mcp"
    }
  }
}
```

#### Modo `stdio` clássico (opcional)

```shell
claude mcp add --scope user ps5-input -e PS5_HOST=IP_DO_PS5 -e PS5_INPUT_PIN=SEU_PIN -- ps5-input-mcp --transport stdio
codex mcp add ps5-input --env PS5_HOST=IP_DO_PS5 --env PS5_INPUT_PIN=SEU_PIN -- ps5-input-mcp --transport stdio
agy mcp add --env PS5_HOST=IP_DO_PS5 --env PS5_INPUT_PIN=SEU_PIN ps5-input ps5-input-mcp --transport stdio
```

## API HTTP do Payload (`http://IP_DO_PS5:9096`)

`GET /` e `GET /api/status` são abertos; demais endpoints exigem o cabeçalho `X-PIN`.

| Endpoint | Descrição |
| :--- | :--- |
| `GET /` | Interface web interativa do DualSense Virtual |
| `GET /api/status` | Versão, firmware, estado da conexão e handle |
| `GET /api/probe` | Diagnóstico de `/dev/hid` e `user_id` padrão |
| `POST /api/connect` | Conecta DualSense virtual (`?user_id=...` opcional) |
| `POST /api/disconnect` | Reseta para neutro e remove o dispositivo virtual |
| `POST /api/press?button=CROSS+L1&hold_ms=80` | Pressiona e solta botão/combo |
| `POST /api/hold?button=R1` · `POST /api/release` | Segura / solta botões ou reseta tudo |
| `POST /api/stick?stick=left&x=1000&y=0&duration_ms=200` | Move analógico (`-1000..1000`) |
| `POST /api/trigger?trigger=r2&value=255&duration_ms=100` | Aciona gatilho (`0..255`) |
| `POST /api/touch?count=1&id1=1&x1=960&y1=540` | Controla touchpad (`1920x1080`) |
| `POST /api/motion?gx=0&gy=0&gz=0&ax=0&ay=1000&az=0` | Define IMU (milli-unidades) |
| `POST /api/state?mask=4000&lx=128&ly=128&rx=128&ry=128&l2=0&r2=0` | Frame completo atômico |
| `POST /api/shutdown` | Desconecta o controle e encerra o daemon |

## Compilação e Testes

```powershell
# Testes do protocolo Rust (#![no_std])
cargo test --workspace

# Testes do servidor Python MCP (HTTP, TCP, lockout, multi-console e Streamable HTTP /mcp)
uv run --project mcp --extra dev pytest -v mcp/tests

# Build completo em Docker (testes Rust + payload ps5-inputd.elf + testes Python + wheel .whl)
.\build.ps1
```

## Documentação Adicional

- [ARCHITECTURE.md](ARCHITECTURE.md) — Arquitetura híbrida Rust + Python Streamable HTTP e detalhes do `/dev/hid`.
- [ROADMAP.md](ROADMAP.md) — Próximas features (multiplayer 2–4 controles, teclado/mouse, leitura de háptica/gatilhos adaptativos e replay TAS).

## Licença

[GPL-3.0-only](LICENSE.txt)
