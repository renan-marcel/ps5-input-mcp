# Roadmap — `ps5-input-mcp`

Ideias e próximas entregas para expandir o controle virtual de PS5 assistido por IA:

## v0.2.0 — Multiplayer & Novos Dispositivos HID
- **Multiplayer local (2 a 4 DualSense virtuais simultâneos)**: pool de slots (`pad_id: 0..3`) com `user_id` independente ou guest (`0xFFFFFFFF`), permitindo testar split-screen, menus cooperativos e lobbies locais com um único agente.
- **Teclado e Mouse virtuais via `/dev/hid`**: digitação de texto em campos de busca/login/console de debug (`ps5_type_text`) e controle de cursor/FPS via mouse virtual.
- **Botão Mute & Microfone virtual**: mapeamento do bit `MUTE` e estado auxiliar do DualSense.

## v0.3.0 — Feedback Háptico & Gatilhos Adaptativos (Saída do Console)
- **Leitura de feedback (`ps_pad_read_output`)**: expor uma tool `ps5_input_read_feedback` que lê do console os valores ativos de vibração (motores esquerdo/direito), cor da Lightbar RGB e resistência dos **Adaptive Triggers (L2/R2)** — excelente para agentes validarem se um jogo realmente disparou rumble ou efeito de gatilho em um evento específico!

## v0.4.0 — Gameplay, Gravação e Replay Determinístico
- **Gravador/Reprodutor de sessões (`.ps5macro` / TAS-style)**: gravar sequências temporizadas com resolução de 60 Hz (`16.6 ms` por frame), suporte a curvas suaves de analógico (easing/círculos/mira) e interpolação de giroscópio (*flick-stick* / *gyro aim*).
- **Streaming de input em tempo real (UDP / TCP persistente a 60–120 Hz)**: canal de baixíssima latência para bots de gameplay, stress-tests de movimentação e testes de câmera em jogos 3D.

## v0.5.0 — Loop Fechado com Visão (`ps5-screen-mcp` + `ps5-input-mcp`)
- **Primitivas de navegação orientada a objetivo**: combinar capturas com crop do `ps5-screen-mcp` + ações do `ps5-input-mcp` para testar menus, smoke tests pós-build e validação automática de telas de erro/carregamento.
