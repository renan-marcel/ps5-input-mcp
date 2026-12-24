# Arquitetura — `ps5-input-mcp`

## Visão Geral

```text
[Agente de IA] <--(MCP JSON-RPC / stdio)--> [ps5-input-mcp (Rust)]
                                                     |
                                                     |-- TCP :9096 (AUTH PIN + comandos ASCII)
                                                     |-- TCP :9021 (deploy opcional via elfldr)
                                                     v
                                           [ps5-inputd.elf (PS5)]
                                           Rust no_std + PS5_PayloadSDK
                                                     |
                                                     |-- /dev/hid (IOCTL_ADD / INSERT / DELETE)
                                                     |-- /user/home/<hex> (auto-bind de usuário)
                                                     +-- /data/ps5-input-mcp/pin.txt (0600)
```

## Módulos

### 1. `crates/protocol` (`#![no_std]`)
Compartilhado em tempo de compilação entre o payload do PS5 e o servidor MCP no host:
- `auth.rs`: comparação em tempo constante (`constant_time_eq`) e máquina de estados `AuthGuard` (5 tentativas -> lockout de 30s).
- `pad.rs`: bitmasks `ScePadButton`, mapeamento normalizado de analógicos (`-1000..1000` -> `0..255`, `0 -> 128`), construtor do descritor de dispositivo (`0xA8`) e construtor do bloco de estado HID (`0xA8` bytes com botões, analógicos, gatilhos, até 2 dedos no touchpad `1920x1080` e IMU completo).
- `command.rs`: parser zero-allocation de comandos ASCII (`PING`, `PROBE`, `AUTH`, `CONNECT`, `DISCONNECT`, `PRESS`, `HOLD`, `RELEASE`, `STICK`, `TRIGGER`, `TOUCH`, `MOTION`, `STATE`, `SHUTDOWN`).

### 2. `payload/` (`ps5-inputd.elf`, `#![no_std]` Rust + `PS5_PayloadSDK`)
- Compilado como `staticlib` para `x86_64-unknown-freebsd` (`-C relocation-model=pic -C force-unwind-tables=yes`) e linkado por `prospero-clang` com `-lps5platform -lkernel_sys` contra a revisão pinada de [`renan-marcel/PS5_PayloadSDK`](https://github.com/renan-marcel/PS5_PayloadSDK) (`docker/sdk.ref`).
- `c_shim/sys_shim.c`: fina camada C (~190 linhas) compilada com `-Wall -Wextra -Werror` contra os headers oficiais do SDK para chamadas cujo layout varia por OS (`sockaddr_in`, `pollfd`, `dirent`, `sigaction`, `sysctl` `KERN_PROC_PROC`, `ioctl` variádico e `arc4random_buf`).
- `src/hid.rs`: gerencia o ciclo de vida do dispositivo virtual no `/dev/hid`:
  - `IOCTL_ADD` (`0xC018482A`) com `desc[0]=3`, `desc[0x1C..0x20]=user_id`, `desc[0x20]=1`.
  - `IOCTL_INSERT` (`0x8018482C`, FW 5.xx–13.xx) com fallback automático para `IOCTL_INSERT_SHORT` (`0x8010482C`, FW 4.xx).
  - `IOCTL_DELETE` (`0x80104850`) garantido via `Drop` e em `DISCONNECT`, `SHUTDOWN`, `SIGTERM`, `SIGINT`.
- **Deadman timer (30s)**: se qualquer botão/analógico/touch permanecer ativo sem comandos por 30 segundos, `enforce_deadman()` envia automaticamente um frame neutro.

### 3. `mcp/` (`ps5-input-mcp`, Rust nativo)
- Binário único zero-runtime usando apenas `serde`, `serde_json` e `ps5-input-protocol`.
- Implementa MCP JSON-RPC 2.0 sobre stdio (`initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`) com `ToolAnnotations` e `instructions` de segurança contra brute-force de PIN.
- Suporta modo clássico (`PS5_HOST` + `PS5_INPUT_PIN`) e multi-console opcional (`PS5_TARGETS` / `PS5_TARGETS_FILE` + `PS5_DEFAULT_TARGET`).
