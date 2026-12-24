# ps5-input-mcp

Controle DualSense virtual nativo para PS5 desbloqueado via **MCP (Model Context Protocol)** — **100% escrito em Rust**, com payload `no_std` construído sobre [`renan-marcel/PS5_PayloadSDK`](https://github.com/renan-marcel/PS5_PayloadSDK) e servidor MCP em binário nativo (sem dependências de runtime no host).

Parte da [**PS5 MCP Suite**](https://renan-marcel.github.io/ps5-mcp-suite/) (`ps5launcher` + `ps5-screen-mcp` + `ps5debug-mcp` + `ps5-input-mcp`).

## Destaques

- **Injeção nativa via `/dev/hid` (zero modal de usuário)**: registra um DualSense virtual diretamente associado ao usuário logado em `/user/home/<hex>`, sem exibir a tela *"Quem está usando este controle?"* e sem depender de `libScePad`/`libSceMbus`.
- **Compatibilidade multi-firmware**: detecta automaticamente o ioctl de inserção de estado (`0x8018482C` em FW `5.xx–13.xx` com fallback automático para `0x8010482C` em FW `4.xx`).
- **Rust ponta a ponta**:
  - `crates/protocol`: crate `#![no_std]` compartilhada (máscaras de botões, bloco HID `0xA8`, parser de comandos e `AuthGuard`).
  - `payload/`: daemon residente `ps5-inputd.elf` em `#![no_std]` Rust sobre `PS5_PayloadSDK` (`ps5-platform::notify`, `ps5-platform::fs`, `ps5-platform::time`).
  - `mcp/`: servidor MCP nativo `ps5-input-mcp` (JSON-RPC 2.0 sobre stdio, binário único para Windows e Linux).
- **Segurança no padrão da suíte**:
  - PIN aleatório de 6 dígitos persistido em `/data/ps5-input-mcp/pin.txt` (`0600`), comparação em tempo constante e lockout de **30 segundos** após **5 erros**.
  - **Deadman safety timer (30s)**: se um botão ou analógico ficar segurado sem novos comandos, o daemon zera para neutro automaticamente.
  - **Teardown garantido**: `IOCTL_DELETE` (`0x80104850`) é sempre executado em `DISCONNECT`, `SHUTDOWN`, `SIGTERM` ou `SIGINT`.
  - **Modo silencioso**: `--quiet` / `-q` ou arquivo marcador `/data/ps5-input-mcp/quiet` suprime o toast inicial na TV.
  - **Multi-console opcional**: modo padrão simples (`PS5_HOST` + `PS5_INPUT_PIN`) ou múltiplos consoles via `PS5_TARGETS` / `PS5_TARGETS_FILE`.

## Ferramentas MCP

| Tool | Descrição |
| :--- | :--- |
| `ps5_input_status` | Consulta `PING` (versão, firmware, estado da conexão) e opcionalmente `PROBE` (`/dev/hid` e usuário padrão). |
| `ps5_input_deploy_payload` | Envia `ps5-inputd.elf` ao `elfldr` (`:9021`) e aguarda `PING` responder. |
| `ps5_input_connect` | Conecta o DualSense virtual (aceita `user_id` hex opcional ou auto-detecta). |
| `ps5_input_disconnect` | Reseta entradas para neutro e remove o controle virtual do `/dev/hid`. |
| `ps5_press` | Pressiona e solta botão ou combo (`CROSS`, `L1+R1`, `OPTIONS`, `PS`, `TOUCHPAD`, etc.) com `hold_ms`, `repeat` e `interval_ms`. |
| `ps5_hold` | Mantém um ou mais botões pressionados até `ps5_release` (ou deadman de 30s). |
| `ps5_release` | Solta botões específicos ou zera o controle inteiro para neutro. |
| `ps5_stick` | Move analógico `left` ou `right` em coordenadas normalizadas `[-1.0, 1.0]` com `duration_ms` opcional. |
| `ps5_trigger` | Aciona gatilho analógico `l2` ou `r2` em `[0.0, 1.0]` com `duration_ms` opcional. |
| `ps5_touch` | Interage com o touchpad capacitivo (`1920x1080`): `tap`, `swipe`, `set` ou `release`. |
| `ps5_motion` | Define giroscópio (`rad/s`), acelerômetro (`g`) e orientação (quaternion) ou `rest: true`. |
| `ps5_play_macro` | Executa uma sequência determinística de passos (`press`, `hold`, `release`, `stick`, `trigger`, `touch`, `state`, `wait`) em uma única sessão TCP. |

## Instalação Rápida

### 1. Enviar o payload ao PS5

Baixe `ps5-inputd.elf` da [página de Releases](https://github.com/renan-marcel/ps5-input-mcp/releases) e envie via `elfldr` (porta `9021`) ou `ps5launcher`:

```bash
nc -q 0 IP_DO_PS5 9021 < ps5-inputd.elf
```

Ao iniciar, o PS5 exibe uma notificação com a porta (`9096`) e o **PIN de 6 dígitos** (salvo em `/data/ps5-input-mcp/pin.txt`). Para silenciar o toast em recargas futuras, crie `/data/ps5-input-mcp/quiet` ou inicie com `--quiet`.

### 2. Instalar o servidor MCP no host

Baixe o binário da release (`ps5-input-mcp-windows-x86_64.exe` ou `ps5-input-mcp-linux-x86_64`) ou compile localmente com Cargo:

```bash
cargo install --path mcp
```

### 3. Registrar no seu cliente MCP

#### Claude Code
```bash
claude mcp add ps5-input \
  -e PS5_HOST=IP_DO_PS5 \
  -e PS5_INPUT_PIN=SEU_PIN \
  -- ps5-input-mcp
```

#### Codex
```bash
codex mcp add ps5-input \
  --env PS5_HOST=IP_DO_PS5 \
  --env PS5_INPUT_PIN=SEU_PIN \
  -- ps5-input-mcp
```

#### JSON (`mcpServers` — Antigravity / Claude Desktop / Cursor)
```json
{
  "mcpServers": {
    "ps5-input": {
      "command": "ps5-input-mcp",
      "env": {
        "PS5_HOST": "IP_DO_PS5",
        "PS5_INPUT_PIN": "SEU_PIN"
      }
    }
  }
}
```

### Variáveis de Ambiente

| Variável | Padrão | Descrição |
| :--- | :--- | :--- |
| `PS5_HOST` | *(obrigatório no modo simples)* | IP do PS5 na rede local. |
| `PS5_INPUT_PIN` | *(obrigatório para comandos)* | PIN de 6 dígitos exibido pelo payload. |
| `PS5_INPUT_PORT` | `9096` | Porta TCP do daemon `ps5-inputd`. |
| `PS5_ELFLDR_PORT` | `9021` | Porta do `elfldr` para `ps5_input_deploy_payload`. |
| `PS5_PAYLOAD_PATH` | *(opcional)* | Caminho padrão para `ps5-inputd.elf`. |
| `PS5_TARGETS` / `PS5_TARGETS_FILE` | *(opcional)* | Habilita modo multi-console (JSON mapeando nome -> `{host, pin, port?}`). |
| `PS5_DEFAULT_TARGET` | *(opcional)* | Alvo padrão quando `target` não é informado no modo multi-console. |

## Compilação e Testes

### Testes do protocolo e servidor MCP (Host)
```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

### Compilar `ps5-inputd.elf` (Docker + `PS5_PayloadSDK`)
```powershell
.\build.ps1
```

Os artefatos são gerados em `out/ps5-inputd.elf` e `out/ps5-input-mcp-linux-x86_64`.

## Documentação Adicional

- [ARCHITECTURE.md](ARCHITECTURE.md) — Arquitetura detalhada, protocolo TCP e layout `/dev/hid`.
- [ROADMAP.md](ROADMAP.md) — Próximas evoluções (multiplayer 2–4 controles, teclado/mouse, haptic feedback, gravação/replay de gameplay e automação fechada com visão).

## Licença

[GPL-3.0-only](LICENSE.txt)
