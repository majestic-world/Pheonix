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

| Ticket | Commit | Evidência |
|---|---|---|
| 01 | `99a28a5` | Seam A, 11 testes |
| 02 e 03 | `103d886` | Seam C para Codex e Claude; rodapé e painel verificados na janela real |
| 04 | `1c159c1` | Seam B nos drivers do Codex e do Claude |
| 05 | `63c7adb` | Mesclagem do perfil testada; alternância e reinício verificados na janela real |
| 06 | `180f317` | Documentação e changelog |
| Revisão | `7c32da9`, `b53bd9b` | Correções dos dois eixos e da revisão das correções; 365 testes passaram, build `fast` sem avisos, rodapé conferido na janela |

## Decisões da revisão

- Corrigidos: respostas de consultas anteriores a desligar e religar, identificadas pela geração do provedor; pausa do provedor mantida ao religar; `Retry-After` em data HTTP estrita; `-32600` do Codex como login ausente; prazo de 10 s com fila de notificações e linhas limitadas a 1 MiB; renovação omitida preservada na mesclagem; cores antes do arredondamento; o painel só cita a pausa que o provedor pediu; linhas do Codex que não sejam UTF-8 encerram a leitura; imports no topo; nomes de janelas do Claude num só lugar.
- Mantidos, com justificativa:
  - User-Agent `Phoenix-IDE/<versão>` em vez de `claude-code/<versão>`: a consulta real respondeu 200 sem se passar pelo CLI.
  - Seam A sem interface `QuotaSource`: o agendamento é puro e os testes injetam os resultados das fontes diretamente; uma interface só para teste seria generalidade especulativa. O despacho real foi verificado na janela.
  - Falha de consulta substitui a leitura, como a spec define os estados.
  - Títulos em inglês da spec seguem o modelo do `to-spec` usado nas outras specs.

## Fallback para o login do Oh My Pi

Pedido do usuário depois da entrega: no Orca, com sessões do OMP, o limite do Claude sumia quando o token do Claude Code vencia. O Phoenix passa a usar, quando o login do Claude Code está vencido ou ausente, o OAuth da Anthropic em `agent.db` do OMP (`auth_credentials`, `provider = 'anthropic'`, sem `disabled_cause` nem `salt`), aberto só para leitura. O plano do Claude Code é mantido quando `accountUuid` e `accountId` coincidem. Nenhum login é renovado pelo Phoenix. Verificado na janela com `CLAUDE_CONFIG_DIR` vazio: o Claude apareceu com os números lidos pelo login do OMP.

Próximo passo: nenhum.
