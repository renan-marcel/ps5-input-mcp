# ps5-input-mcp

**O próprio PS5 é o servidor MCP (Streamable HTTP)!**

`ps5-inputd.elf` é um daemon `#![no_std]` em **Rust** construído sobre [`renan-marcel/ps5-mcp-core`](https://github.com/renan-marcel/ps5-mcp-core) e [`renan-marcel/PS5_PayloadSDK`](https://github.com/renan-marcel/PS5_PayloadSDK) que roda diretamente no PS5 desbloqueado e expõe na **porta `9096`**:

1. **Servidor MCP Streamable HTTP nativo (`http://IP_DO_PS5:9096/mcp`)** — conecte Claude Code, Codex, Antigravity, Cursor ou VS Code **diretamente no IP do PS5**, **sem instalar nada no PC**!
2. **Controle DualSense Virtual no Navegador (`http://IP_DO_PS5:9096/`)** — interface web embutida no próprio `.elf` para controlar o console pelo PC ou celular.
3. **API HTTP REST (`/api/*`) + TCP persistente** na mesma porta `9096` (e bridge Python opcional em `mcp/` caso precise de modo `stdio` clássico, multi-console ou `deploy` via `elfldr`).

Parte da [**PS5 MCP Suite**](https://renan-marcel.github.io/ps5-mcp-suite/).

```text
[Claude / Codex / Antigravity / Cursor]
        |
        |  MCP Streamable HTTP direto (POST http://IP_DO_PS5:9096/mcp + X-PIN / Bearer)
        v
[ps5-inputd.elf rodando NO PS5 · Rust no_std + PS5_PayloadSDK]
        |
        |-- /mcp         -> MCP Streamable HTTP 2025-03-26 (11 tools nativas no console)
        |-- /            -> Controle DualSense Virtual Web (PC / celular)
        |-- /dev/hid     -> DualSense virtual sem popup de seleção de usuário
        +-- /data/ps5-input-mcp/pin.txt (0600, lockout 30s após 5 erros)
```

## Destaques

- **Zero instalação no PC**: basta enviar `ps5-inputd.elf` ao PS5 e apontar o cliente MCP para `http://IP_DO_PS5:9096/mcp` com o PIN de 6 dígitos.
- **100% `#![no_std]` Rust no PS5**: zero alocação dinâmica de heap no motor JSON-RPC/HTTP/HID, compilado sobre [`renan-marcel/PS5_PayloadSDK`](https://github.com/renan-marcel/PS5_PayloadSDK) (`ps5-platform` + `ps5-sys`).
- **DualSense virtual via `/dev/hid` (zero modal de usuário)**: associa o controle virtual direto ao usuário logado em `/user/home/<hex>`, com suporte automático a FW `5.xx–13.xx` (`0x8018482C`) e fallback para FW `4.xx` (`0x8010482C`).
- **Segurança no padrão da suíte**:
  - PIN aleatório de 6 dígitos persistido em `/data/ps5-input-mcp/pin.txt` (`0600`), aceito em **`X-PIN: SEU_PIN`** ou **`Authorization: Bearer SEU_PIN`**.
  - Lockout automático de **30 segundos** após **5 PINs incorretos** (`HTTP 429`).
  - **Deadman safety timer (30s)**: zera botões/analógicos automaticamente se ficarem travados sem novos comandos.
  - **Teardown garantido**: `IOCTL_DELETE` (`0x80104850`) sempre executado em `DISCONNECT`, `SHUTDOWN`, `SIGTERM` ou `SIGINT`.
  - **Modo silencioso**: `--quiet` / `-q` ou arquivo marcador `/data/ps5-input-mcp/quiet`.

## Como Usar (Direto no PS5 — Zero Instalação no PC)

### 1. Enviar `ps5-inputd.elf` ao PS5

Baixe `ps5-inputd.elf` da [última Release](https://github.com/renan-marcel/ps5-input-mcp/releases/latest) e envie para o `elfldr` (porta `9021`):

```bash
nc -q 0 IP_DO_PS5 9021 < ps5-inputd.elf
```

O PS5 exibirá a notificação com a porta (`9096`) e o **PIN de 6 dígitos** (salvo em `/data/ps5-input-mcp/pin.txt`).
- **MCP Streamable HTTP:** `http://IP_DO_PS5:9096/mcp`
- **Controle DualSense Web:** `http://IP_DO_PS5:9096/`

### 2. Conectar seu cliente MCP direto ao PS5

#### Claude Code
```shell
claude mcp add --transport http ps5-input http://IP_DO_PS5:9096/mcp \
  --header "Authorization: Bearer SEU_PIN"
```

#### Codex CLI
```shell
codex mcp add ps5-input --url http://IP_DO_PS5:9096/mcp --bearer-token-env-var PS5_INPUT_PIN
```
Ou direto em `~/.codex/config.toml`:
```toml
[mcp_servers.ps5-input]
url = "http://IP_DO_PS5:9096/mcp"
http_headers = { "Authorization" = "Bearer SEU_PIN" }
```

#### Antigravity / Cursor / VS Code (`mcp_config.json`)
```json
{
  "mcpServers": {
    "ps5-input": {
      "serverUrl": "http://IP_DO_PS5:9096/mcp",
      "headers": {
        "Authorization": "Bearer SEU_PIN"
      }
    }
  }
}
```
*(Também aceita `"X-PIN": "SEU_PIN"` no lugar de `Authorization: Bearer`.)*

## Ferramentas MCP Nativas no PS5 (`/mcp`)

| Tool | Descrição |
| :--- | :--- |
| `ps5_input_status` | Consulta versão, firmware, estado do DualSense virtual e `PROBE` opcional de `/dev/hid`. |
| `ps5_input_connect` | Conecta o DualSense virtual (`/dev/hid`) sem exibir popup de seleção de usuário. |
| `ps5_input_disconnect` | Reseta entradas para neutro e remove o controle virtual do `/dev/hid`. |
| `ps5_press` | Pressiona e solta botão ou combo (`CROSS`, `L1+R1`, `OPTIONS`, `PS`, `TOUCHPAD`, etc.) com `hold_ms`, `repeat` e `interval_ms`. |
| `ps5_hold` | Mantém botões pressionados até `ps5_release` (deadman de 30s). |
| `ps5_release` | Solta botões específicos ou zera o controle inteiro para neutro. |
| `ps5_stick` | Move analógico `left` ou `right` em `[-1.0, 1.0]` com `duration_ms` opcional. |
| `ps5_trigger` | Aciona gatilho `l2` ou `r2` em `[0.0, 1.0]` com `duration_ms` opcional. |
| `ps5_touch` | Interage com o touchpad (`1920x1080`): `tap`, `swipe`, `set` ou `release`. |
| `ps5_motion` | Define giroscópio (`rad/s`), acelerômetro (`g`) e orientação (quaternion) ou `rest: true`. |
| `ps5_play_macro` | Executa até 64 passos (`press`, `hold`, `release`, `stick`, `trigger`, `touch`, `wait`) **direto dentro do PS5** sem jitter de rede! |

## Bridge Python Opcional (`mcp/`, para `stdio` ou Multi-Console)

Se você usar um cliente que só suporte `stdio` ou quiser gerenciar múltiplos consoles (`PS5_TARGETS`) e fazer deploy de `.elf` via `elfldr` (`ps5_input_deploy_payload`), também publicamos o pacote Python opcional `ps5_input_mcp-*.whl`:

```shell
uv tool install https://github.com/renan-marcel/ps5-input-mcp/releases/download/v0.4.0/ps5_input_mcp-0.4.0-py3-none-any.whl
ps5-input-mcp --transport stdio
```

## Compilação e Testes

```powershell
# Testes unitários do motor Rust no_std (protocolo, HTTP, JSON-RPC MCP, HID 0xA8, AuthGuard)
cargo test --workspace

# Testes E2E com o cliente oficial MCP Python SDK (`streamable_http_client`) contra o motor Rust `/mcp`
uv run --project mcp --extra dev pytest -v mcp/tests

# Build completo em Docker (ps5-inputd.elf + wheel opcional + testes Rust e Python)
.\build.ps1
```

## Documentação Adicional

- [ARCHITECTURE.md](ARCHITECTURE.md) — Arquitetura do servidor MCP nativo no PS5, endpoints HTTP/MCP e layout `/dev/hid`.
- [ROADMAP.md](ROADMAP.md) — Próximas features (multiplayer 2–4 controles, teclado/mouse, leitura de háptica/gatilhos adaptativos e replay TAS).

## Licença

[GPL-3.0-only](LICENSE.txt)
