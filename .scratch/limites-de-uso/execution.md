# Execução — limites de uso

Fonte: [spec](spec.md). Checkout atual: dev. Base: 6f7bae7eb8aaf8e135098a2a0f4ec80f04ed3bc6. Índice inicialmente limpo; a pasta da spec era a única alteração não rastreada.

Ordem: 01 → 02 → 03 → 04 → 05 → 06. Seams confirmados pelo usuário: A (armazenamento com fontes falsas e relógio injetado), B (drivers de chat via fio de teste), C (bordas das fontes, puras).

## Verificações prévias

- O chat herda o ambiente do Phoenix (bloco de ambiente nulo no `CreateProcess`): a consulta avulsa enxerga o mesmo `CODEX_HOME` e `CLAUDE_CONFIG_DIR`.
- `%USERPROFILE%\.claude\.credentials.json` contém `claudeAiOauth` com `accessToken`, `expiresAt` (ms) e `subscriptionType`.
- `GET /api/oauth/usage` respondeu 200 com `five_hour` e `seven_day` (`utilization` 0–100, `resets_at` ISO 8601). Outras chaves `seven_day_*` são nomes internos (por exemplo `oauth_apps`, `cowork`); só Opus e Sonnet viram janelas por modelo.
- `codex app-server` 0.174.0: `account/read` devolveu conta `chatgpt` com `planType`; `account/rateLimits/read` devolveu `primary` 300 min e `secondary` 10080 min.
- O `stream-json` do Claude emite `rate_limit_event` com `rate_limit_info` (`utilization` em fração 0–1, `resetsAt` em segundos, `unifiedWindows`), segundo implementações abertas; premissa da spec confirmada.

## Progresso
